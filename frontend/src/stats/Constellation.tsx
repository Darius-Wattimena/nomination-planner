import type {PointerEvent as ReactPointerEvent} from "react";
import {useEffect, useLayoutEffect, useMemo, useRef, useState} from "react";
import {Link as RouterLink} from "react-router";
import {FaBackwardStep, FaExpand, FaForwardStep, FaMagnifyingGlass, FaMinus, FaPause, FaPlay, FaPlus, FaXmark} from "react-icons/fa6";
import {GAMEMODE_NAMES, GAMEMODES} from "../Constants";
import {Gamemode} from "../models/Types";
import ModeIcon from "../ui/ModeIcon";
import {Avatar} from "../ui/Person";
import {Table} from "./Columns";
import type {Camera, Network, Point, Size, Star} from "./sky";
import {backbone, BACKBONE, findStars, firstTogether, firstYears, fit, groupsOf, isVisible, largest, layout, newPairs, pairKey, pan, partnersOf, placeNames, radius, share, shares, starScale, steps, timeline, toScreen, upTo, yearColour, zoomAt} from "./sky";
import type {Link} from "./stats";
import {useScope} from "./useScope";
import {displayName} from "../utils/users";
import "./boardsSky.css";

const CLASSES: Record<Gamemode, string> = {
  [Gamemode.Osu]: "in-osu",
  [Gamemode.Taiko]: "in-taiko",
  [Gamemode.Catch]: "in-catch",
  [Gamemode.Mania]: "in-mania"
}

/** Moving less than this is still a tap */
const DRAG = 6
/** Names of partners that are always shown */
const NAMED_PARTNERS = 8
/** How long a step of playing through the range is shown */
const STEP_TIME = 900

const DATE = new Intl.DateTimeFormat("en", {day: "numeric", month: "short", year: "numeric"})

type Selection = {person: string} | {pair: [string, string]} | {group: number}

/** What the colour of a star says */
type Colouring = "mode" | "year"

const modeNames = (modes: Partial<Record<Gamemode, number>>) => GAMEMODES.filter(mode => modes[mode]).map(mode => GAMEMODE_NAMES[mode]).join(", ")

/** How often a sky is drawn again while dragging it, in milliseconds */
const DRAW_WHILE_DRAGGING = 100

/** Skies larger than this are laid out by a worker, so the page keeps responding meanwhile */
const LAID_OUT_AWAY = 300

/** Where everyone is in the sky, empty while a big one is still being laid out */
function useLayout(data: Network): Map<string, Point> {
  const away = data.people.length > LAID_OUT_AWAY && typeof Worker !== "undefined"
  const here = useMemo(() => away ? undefined : layout(data), [data, away])
  const [laid, setLaid] = useState<{data: Network, points: Map<string, Point>}>()

  useEffect(() => {
    if (!away) return
    const worker = new Worker(new URL("./skyWorker.ts", import.meta.url), {type: "module"})
    worker.onmessage = (event: MessageEvent<[string, Point][]>) => {
      setLaid({data, points: new Map(event.data)})
      worker.terminate()
    }
    // Laid out here after all when the worker can't
    worker.onerror = () => {
      setLaid({data, points: layout(data)})
      worker.terminate()
    }
    worker.postMessage(data)
    return () => worker.terminate()
  }, [data, away])

  return here ?? (laid?.data === data ? laid.points : NOWHERE)
}

const NOWHERE = new Map<string, Point>()

export default function Constellation({data}: {data: Network}) {
  const frame = useRef<HTMLDivElement>(null)
  const svg = useRef<SVGSVGElement>(null)
  const [size, setSize] = useState<Size>()
  const [camera, setCamera] = useState<Camera>()
  const [hovered, setHovered] = useState<string>()
  const [selection, setSelection] = useState<Selection>()
  const [picked, setPicked] = useState<Gamemode>()
  const [search, setSearch] = useState("")
  const [onlyNew, setOnlyNew] = useState(false)
  const [colouring, setColouring] = useState<Colouring>("mode")
  // A step of playing through the range, the whole range when there is none
  const [step, setStep] = useState<number>()
  const [playing, setPlaying] = useState(false)
  const [still] = useState(() => window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ?? false)

  const {range, ofMode, scope, mode} = useScope()
  // Pairs that ranked their first beatmap together in the range, which says nothing for all time
  const first = useMemo(() => firstTogether(ofMode, mode), [ofMode, mode])
  const fresh = useMemo(() => range.key === "all" ? new Set<string>() : newPairs(data.links, first, range), [data, first, range])
  const isNew = (link: Link) => fresh.has(pairKey(link.a, link.b))
  const freshLinks = useMemo(() => data.links.filter(it => fresh.has(pairKey(it.a, it.b))), [data, fresh])
  const inFresh = useMemo(() => new Set(freshLinks.flatMap(it => [it.a, it.b])), [freshLinks])
  const times = useMemo(() => timeline(scope, mode), [scope, mode])
  const stepList = useMemo(() => steps(range), [range])
  const last = stepList.length - 1
  // Up to when the sky is shown, everything when not playing or at the last step
  const until = step !== undefined && step < last ? stepList[step].end.getTime() : undefined
  const period = range.label.startsWith("Last") ? `the ${range.label.toLowerCase().slice(5)}` : range.label === "This year" ? "this year" : range.label

  // Laid out once for the whole range, so nobody moves while playing through it
  const points = useLayout(data)
  const byId = useMemo(() => new Map(data.people.map(it => [it.user.osuId, it])), [data])
  const backboneLinks = useMemo(() => backbone(data.links), [data])
  const groups = useMemo(() => groupsOf(data), [data])
  // When everyone started, over all time, not only the range
  const years = useMemo(() => firstYears(ofMode, mode), [ofMode, mode])
  const known = data.people.map(it => years.get(it.user.osuId)).filter((it): it is number => it !== undefined)
  const firstYear = -largest(known.map(it => -it)), lastYear = largest(known)
  const colourOf = (star: Star) => yearColour(share(years.get(star.user.osuId) ?? lastYear, firstYear, lastYear))
  const most = useMemo(() => largest(data.people.map(it => it.count), 1), [data])
  const strongest = useMemo(() => largest(data.links.map(it => it.count), 1), [data])
  const countOf = (star: Star) => until === undefined ? star.count : upTo(times.people.get(star.user.osuId), until)
  const togetherOf = (link: Link) => until === undefined ? link.count : upTo(times.links.get(pairKey(link.a, link.b)), until)

  // Playing shows the next step after a while, and stops at the end
  useEffect(() => {
    if (!playing) return
    const timer = window.setTimeout(() => {
      if (step === undefined || step >= last) setPlaying(false)
      else setStep(step + 1)
    }, STEP_TIME)
    return () => window.clearTimeout(timer)
  }, [playing, step, last])

  function play() {
    if (playing) return setPlaying(false)
    if (step === undefined || step >= last) setStep(0)
    setPlaying(true)
  }

  function goTo(next: number) {
    setPlaying(false)
    setStep(Math.max(0, Math.min(last, next)))
  }
  const nameOf = (id: string) => {
    const user = byId.get(id)?.user
    return user ? displayName(user) : ""
  }

  // The sky takes the room it gets, which differs between a phone and a desktop
  useLayoutEffect(() => {
    const element = frame.current
    if (!element) return
    const measure = () => setSize(it => {
      const next = {width: element.clientWidth, height: element.clientHeight}
      return it && it.width === next.width && it.height === next.height ? it : next
    })
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(element)
    return () => observer.disconnect()
  }, [])

  // Start with everyone in view
  if (size && size.width > 0 && !camera && points.size > 0) setCamera(fit(Array.from(points.values()), size))

  function focusOn(ids: string[]) {
    if (!size) return
    const known = ids.map(it => points.get(it)).filter((it): it is Point => !!it)
    if (known.length === 0) return
    const target = fit(known, size)
    setCamera(known.length === 1 ? {...target, zoom: Math.max(camera?.zoom ?? 1, 1)} : target)
  }

  function choose(id: string) {
    setSelection({person: id})
    setSearch("")
    focusOn([id, ...partnersOf(data.links, id).slice(0, 5).map(it => it.id)])
  }

  function chooseGroup(index: number) {
    setSelection({group: index})
    setSearch("")
    focusOn(groups[index].members.map(it => it.user.osuId))
  }

  function choosePair(a: string, b: string) {
    setSelection({pair: [a, b]})
    focusOn([a, b])
  }

  // Zooming with the mouse wheel, which needs a listener that may stop the page from scrolling
  useEffect(() => {
    const element = svg.current
    if (!element || !size) return
    const wheel = (event: WheelEvent) => {
      event.preventDefault()
      const bounds = element.getBoundingClientRect()
      const delta = event.deltaY * (event.deltaMode === 1 ? 16 : 1)
      setCamera(it => it && zoomAt(it, size, Math.exp(-delta * .0015), {x: event.clientX - bounds.left, y: event.clientY - bounds.top}))
    }
    element.addEventListener("wheel", wheel, {passive: false})
    return () => element.removeEventListener("wheel", wheel)
  }, [size])

  // Dragging with a mouse or a finger, pinching with two fingers
  const pointers = useRef(new Map<number, Point>())
  const gesture = useRef({start: {x: 0, y: 0}, moved: false})
  // While dragging the drawn sky only moves along, and is drawn again at most every so often, as drawing thousands of stars
  // on every move of the pointer makes dragging stutter
  const layer = useRef<SVGGElement>(null)
  const dragged = useRef({x: 0, y: 0, drawnAt: 0})

  function showDragged() {
    const {x, y} = dragged.current
    if (x === 0 && y === 0) layer.current?.removeAttribute("transform")
    else layer.current?.setAttribute("transform", `translate(${x} ${y})`)
  }

  function drawDragged() {
    const {x, y} = dragged.current
    dragged.current = {x: 0, y: 0, drawnAt: performance.now()}
    if (x !== 0 || y !== 0) setCamera(it => it && pan(it, x, y))
  }

  // Once drawn again, whatever was dragged since is still shown moved along
  useLayoutEffect(showDragged, [camera])

  function position(event: ReactPointerEvent): Point {
    const bounds = svg.current!.getBoundingClientRect()
    return {x: event.clientX - bounds.left, y: event.clientY - bounds.top}
  }

  function down(event: ReactPointerEvent) {
    if (event.button !== 0) return
    const at = position(event)
    pointers.current.set(event.pointerId, at)
    if (pointers.current.size === 1) gesture.current = {start: at, moved: false}
  }

  function move(event: ReactPointerEvent) {
    const before = pointers.current.get(event.pointerId)
    if (!before || !size) return
    const at = position(event)
    pointers.current.set(event.pointerId, at)
    const other = Array.from(pointers.current.entries()).find(([id]) => id !== event.pointerId)?.[1]

    if (other) {
      const distanceBefore = Math.max(1, Math.hypot(before.x - other.x, before.y - other.y))
      const distance = Math.max(1, Math.hypot(at.x - other.x, at.y - other.y))
      const middleBefore = {x: (before.x + other.x) / 2, y: (before.y + other.y) / 2}
      const middle = {x: (at.x + other.x) / 2, y: (at.y + other.y) / 2}
      gesture.current.moved = true
      drawDragged()
      setCamera(it => it && pan(zoomAt(it, size, distance / distanceBefore, middle), middle.x - middleBefore.x, middle.y - middleBefore.y))
      return
    }
    const {start} = gesture.current
    if (!gesture.current.moved && Math.hypot(at.x - start.x, at.y - start.y) < DRAG) return
    if (!gesture.current.moved) {
      gesture.current.moved = true
      svg.current!.setPointerCapture(event.pointerId)
    }
    dragged.current.x += at.x - before.x
    dragged.current.y += at.y - before.y
    showDragged()
    if (performance.now() - dragged.current.drawnAt > DRAW_WHILE_DRAGGING) drawDragged()
  }

  function up(event: ReactPointerEvent) {
    pointers.current.delete(event.pointerId)
    drawDragged()
  }

  // Who is looked at: the person pointed at, otherwise who was selected
  const selected = selection && "person" in selection ? selection.person : undefined
  const pair = selection && "pair" in selection ? selection.pair : undefined
  const group = selection && "group" in selection ? groups[selection.group] : undefined
  const inGroup = useMemo(() => new Set(group?.members.map(it => it.user.osuId)), [group])
  const focus = hovered ?? selected
  const partners = useMemo(() => focus ? partnersOf(data.links, focus) : [], [data, focus])
  const close = focus ? new Set([focus, ...partners.map(it => it.id)]) : pair ? new Set(pair) : inGroup
  const lit = (id: string) => close.size > 0 ? close.has(id) : (!onlyNew || inFresh.has(id)) && (!picked || !!byId.get(id)?.modes[picked])
  const pairLink = useMemo(() => pair && data.links.find(it => (it.a === pair[0] && it.b === pair[1]) || (it.a === pair[1] && it.b === pair[0])), [data, pair])

  const scale = camera ? starScale(camera.zoom) : 1
  // Nobody until the sky is laid out
  const screen = new Map(camera && size ? data.people.filter(it => points.has(it.user.osuId)).map(it => [it.user.osuId, toScreen(camera, size, points.get(it.user.osuId)!)]) : [])
  // While playing, only who ranked something by then
  const shown = until === undefined ? data.people : data.people.filter(it => countOf(it) > 0)
  const sizes = new Map(shown.map(it => [it.user.osuId, radius(countOf(it), most) * scale]))
  const visible = size ? shown.filter(it => screen.has(it.user.osuId) && isVisible(screen.get(it.user.osuId)!, size)) : []

  const base = onlyNew ? freshLinks : [...backboneLinks, ...freshLinks.slice(0, 40)]
  const drawn = new Set([...base, ...partners.map(it => it.link), ...(pairLink ? [pairLink] : [])])
  const lineLit = (link: Link) => focus ? link.a === focus || link.b === focus : pair ? link === pairLink : group ? inGroup.has(link.a) && inGroup.has(link.b) : (!onlyNew || isNew(link)) && (!picked || !!link.modes[picked])
  const lines = size ? Array.from(drawn).filter(link => {
    if (until !== undefined && togetherOf(link) === 0) return false
    const a = screen.get(link.a), b = screen.get(link.b)
    return !!a && !!b && Math.max(a.x, b.x) > 0 && Math.min(a.x, b.x) < size.width && Math.max(a.y, b.y) > 0 && Math.min(a.y, b.y) < size.height
  }).sort((a, b) => Number(lineLit(a)) - Number(lineLit(b))) : []

  // Names that fit, those that matter now first
  const always = new Set([...(focus ? [focus, ...partners.slice(0, NAMED_PARTNERS).map(it => it.id)] : []), ...(pair ?? []),
    ...(group && !focus ? group.members.slice(0, NAMED_PARTNERS).map(it => it.user.osuId) : [])])
  const order = picked ? [...visible.filter(it => it.modes[picked]), ...visible.filter(it => !it.modes[picked])] : visible
  const named = size ? placeNames(order, screen, sizes, size, always) : new Set<string>()

  const present = GAMEMODES.filter(own => data.people.some(it => it.modes[own]))
  const found = findStars(data.people, search)
  const person = selected ? byId.get(selected) : undefined
  const selectedPartners = useMemo(() => selected ? partnersOf(data.links, selected) : [], [data, selected])
  const mostTogether = largest(selectedPartners.map(it => it.link.count), 1)
  const searching = search.trim() !== ""

  const star = (it: Star) => {
    const {user} = it
    const count = countOf(it)
    const point = screen.get(user.osuId)!
    const r = sizes.get(user.osuId)!
    const parts = shares(it)
    let start = 0
    return (
      <a key={user.osuId} className="star" href={`/team?user=${user.osuId}`} data-faded={!lit(user.osuId) || undefined}
         data-active={focus === user.osuId || pair?.includes(user.osuId) || undefined}
         aria-label={`${displayName(user)}, ${count} ranked in ${parts.map(part => GAMEMODE_NAMES[part.mode]).join(" and ")}${years.has(user.osuId) ? `, first in ${years.get(user.osuId)}` : ""}`}
         onPointerEnter={event => event.pointerType === "mouse" && setHovered(user.osuId)}
         onPointerLeave={() => setHovered(undefined)}
         onFocus={() => setHovered(user.osuId)}
         onBlur={() => setHovered(undefined)}
         onClick={event => {
           // Opening the profile in another tab still works
           if (event.ctrlKey || event.metaKey) return
           event.preventDefault()
           if (!gesture.current.moved) choose(user.osuId)
         }}>
        <circle className="star-hit" cx={point.x} cy={point.y} r={Math.max(r + 6, 14)}/>
        <circle className="star-ring" cx={point.x} cy={point.y} r={r + 2}/>
        {colouring === "year" && <circle cx={point.x} cy={point.y} r={r} style={{fill: colourOf(it)}}/>}
        {colouring === "mode" && parts.map(({mode, part}) => {
          const offset = start
          start += part
          return <circle key={mode} className={`star-part ${CLASSES[mode]}`} cx={point.x} cy={point.y} r={r / 2} strokeWidth={r} pathLength={100}
                         strokeDasharray={parts.length === 1 ? undefined : `${part * 100} 100`} strokeDashoffset={-offset * 100}/>
        })}
        {named.has(user.osuId) && <text x={point.x} y={point.y + r + 15} textAnchor="middle">{displayName(user)}</text>}
      </a>
    )
  }

  const zoomButton = (factor: number) => size && setCamera(it => it && zoomAt(it, size, factor, {x: size.width / 2, y: size.height / 2}))

  return (
    <figure className="chart constellation">
      <div className="constellation-legend">
      <div className="chips colour-by" role="group" aria-label="Colour by">
        <span className="muted">Colour by</span>
        <button className="chip" aria-pressed={colouring === "mode"} onClick={() => setColouring("mode")}>Mode</button>
        <button className="chip" aria-pressed={colouring === "year"} onClick={() => setColouring("year")}>First year</button>
      </div>
      {colouring === "year" && known.length > 0 &&
        <div className="year-legend" role="img" aria-label={`The colour is the year of someone's first ranked nomination, from ${firstYear} faint to ${lastYear} bright`}>
          <span>{firstYear}</span>
          <span className="year-ramp" style={{background: `linear-gradient(to right, ${[0, .25, .5, .75, 1].map(yearColour).join(", ")})`}}/>
          <span>{lastYear}</span>
          <span className="muted">first ranked nomination</span>
        </div>
      }
      <div className="chips" role="group" aria-label="Highlight a mode">
        {present.map(mode => (
          <button key={mode} className={`chip ${CLASSES[mode]}`} aria-label={GAMEMODE_NAMES[mode]} aria-pressed={picked === mode} disabled={present.length === 1}
                  onClick={() => setPicked(picked === mode ? undefined : mode)}>
            {colouring === "mode" && <span className="legend-dot"/>}<ModeIcon mode={mode}/>{GAMEMODE_NAMES[mode]}
          </button>
        ))}
        {fresh.size > 0 &&
          <button className="chip sky-new-toggle" aria-pressed={onlyNew} onClick={() => setOnlyNew(!onlyNew)}>
            <span className="sky-new-line" aria-hidden/>Only new pairs ({fresh.size})
          </button>
        }
      </div>
      </div>
      {last > 0 &&
        <div className="sky-time" role="group" aria-label="Play through time">
          {!still &&
            <button className="icon-button" aria-label={playing ? "Pause" : "Play through time"} title={playing ? "Pause" : "Play through time"} onClick={play}>
              {playing ? <FaPause/> : <FaPlay/>}
            </button>
          }
          <button className="icon-button" aria-label="Step back" title="Step back" disabled={step === 0} onClick={() => goTo((step ?? last) - 1)}><FaBackwardStep/></button>
          <button className="icon-button" aria-label="Step forward" title="Step forward" disabled={step === undefined || step >= last} onClick={() => goTo((step ?? last) + 1)}><FaForwardStep/></button>
          <input type="range" min={0} max={last} step={1} value={step ?? last} aria-label="Ranked up to" aria-valuetext={stepLabel(stepList[step ?? last].label)}
                 onChange={event => goTo(Number(event.target.value))}/>
          <span className="sky-time-label" aria-live={playing ? "off" : "polite"}>
            {until === undefined ? `All of ${period}` : stepLabel(stepList[step!].label)}
            <span className="muted"> · {shown.length} nominators, {until === undefined ? data.links.length : data.links.filter(it => togetherOf(it) > 0).length} pairs</span>
          </span>
        </div>
      }
      <div className="sky">
        <div className="sky-frame" ref={frame}>
          <svg ref={svg} width={size?.width} height={size?.height} role="group" aria-label="Nominators placed near those they ranked with most, connected by the beatmaps they ranked together"
               onPointerDown={down} onPointerMove={move} onPointerUp={up} onPointerCancel={up}>
            <rect className="sky-background" width="100%" height="100%" onClick={() => !gesture.current.moved && setSelection(undefined)}/>
            <g ref={layer}>
            {lines.map(link => {
              const a = screen.get(link.a)!, b = screen.get(link.b)!
              const highlighted = lineLit(link)
              return <line key={`${link.a}-${link.b}`} className={`star-link ${colouring === "mode" ? CLASSES[link.mode] : "star-link-plain"}`} data-faded={!highlighted || undefined}
                           data-active={(focus || pair || picked || onlyNew) && highlighted || undefined} data-new={isNew(link) || undefined}
                           x1={a.x} y1={a.y} x2={b.x} y2={b.y} strokeWidth={(1 + 5 * togetherOf(link) / strongest) * Math.sqrt(scale)}/>
            })}
            {visible.filter(it => !lit(it.user.osuId)).map(star)}
            {visible.filter(it => lit(it.user.osuId) && !always.has(it.user.osuId)).map(star)}
            {visible.filter(it => always.has(it.user.osuId)).map(star)}
            </g>
          </svg>
          <div className="sky-controls" role="group" aria-label="Zoom">
            <button className="icon-button" aria-label="Zoom in" title="Zoom in" onClick={() => zoomButton(1.5)}><FaPlus/></button>
            <button className="icon-button" aria-label="Zoom out" title="Zoom out" onClick={() => zoomButton(1 / 1.5)}><FaMinus/></button>
            <button className="icon-button" aria-label="Show everyone" title="Show everyone" onClick={() => size && setCamera(fit(Array.from(points.values()), size))}><FaExpand/></button>
          </div>
        </div>

        <aside className="sky-panel">
          <label className="search">
            <FaMagnifyingGlass aria-hidden/>
            <input id="constellation-search" type="search" aria-label="Find a nominator" placeholder="Find a nominator" value={search} onChange={event => setSearch(event.target.value)}/>
          </label>

          {searching &&
            <ul className="sky-list" aria-label="Found">
              {found.length === 0 && <li className="muted">Nobody with that name ranked something here.</li>}
              {found.map(it => (
                <li key={it.user.osuId}>
                  <button onClick={() => choose(it.user.osuId)}><span>{displayName(it.user)}</span><span className="load-text">{it.count} ranked</span></button>
                </li>
              ))}
            </ul>
          }

          {!searching && person &&
            <section aria-label={displayName(person.user)}>
              <header className="sky-person">
                <Avatar user={person.user}/>
                <div>
                  <RouterLink to={`/team?user=${person.user.osuId}`}>{displayName(person.user)}</RouterLink>
                  <span className="muted">{person.count} ranked, {shares(person).map(it => `${person.modes[it.mode]} ${GAMEMODE_NAMES[it.mode]}`).join(", ")}</span>
                </div>
                <button className="icon-button" aria-label="Show everyone again" title="Show everyone again" onClick={() => setSelection(undefined)}><FaXmark/></button>
              </header>
              <dl className="sky-card">
                <div><dt>Nominations</dt><dd>{person.count}</dd></div>
                <div><dt>Partners</dt><dd>{selectedPartners.length}</dd></div>
              </dl>
              {selectedPartners.length > 0 &&
                <p className="sky-top">Most with {selectedPartners.slice(0, 3).map(it => `${nameOf(it.id)} (${it.link.count})`).join(", ")}</p>
              }
              <RouterLink className="link" to={`/team?user=${person.user.osuId}`}>Open the profile</RouterLink>
              <h3>Ranked together with {selectedPartners.length}</h3>
              {selectedPartners.length === 0 && <p className="muted">Nobody else in this selection.</p>}
              <ul className="sky-list">
                {selectedPartners.map(({id, link}) => (
                  <li key={id}>
                    <button onClick={() => choose(id)}>
                      <span>{nameOf(id)}</span><span className="load-text">{link.count}</span>
                      <span className="load" aria-hidden><span className="load-check" style={{width: `${link.count / mostTogether * 100}%`}}/></span>
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          }

          {!searching && pair &&
            <section aria-label="Pair">
              <header className="sky-person">
                <div>
                  <strong>{nameOf(pair[0])} and {nameOf(pair[1])}</strong>
                  {pairLink && <span className="muted">{pairLink.count} ranked together, {modeNames(pairLink.modes)}</span>}
                </div>
                <button className="icon-button" aria-label="Show everyone again" title="Show everyone again" onClick={() => setSelection(undefined)}><FaXmark/></button>
              </header>
              <ul className="sky-list">
                {pair.map(id => <li key={id}><button onClick={() => choose(id)}><span>Everyone {nameOf(id)} ranked with</span></button></li>)}
              </ul>
            </section>
          }

          {!searching && group &&
            <section aria-label="Group">
              <header className="sky-person">
                <div>
                  <strong>{groupName(group.members)}</strong>
                  <span className="muted">{group.members.length} nominators, {group.together} ranked together</span>
                </div>
                <button className="icon-button" aria-label="Show everyone again" title="Show everyone again" onClick={() => setSelection(undefined)}><FaXmark/></button>
              </header>
              <ul className="sky-list">
                {group.members.map(it => (
                  <li key={it.user.osuId}><button onClick={() => choose(it.user.osuId)}><span>{displayName(it.user)}</span><span className="load-text">{it.count} ranked</span></button></li>
                ))}
              </ul>
            </section>
          }

          {!searching && !selection && groups.length > 0 &&
            <section aria-label="Groups that rank together">
              <h3>Groups that rank together</h3>
              <ol className="sky-list">
                {groups.slice(0, 8).map((it, index) => (
                  <li key={it.members[0].user.osuId}>
                    <button onClick={() => chooseGroup(index)}>
                      <span>{groupName(it.members)}</span><span className="load-text">{it.members.length}</span>
                    </button>
                  </li>
                ))}
              </ol>
            </section>
          }

          {!searching && !selection &&
            <section aria-label="Strongest pairs">
              <h3>Strongest pairs</h3>
              {data.links.length === 0 && <p className="muted">Nobody ranked together here.</p>}
              <ol className="sky-list">
                {data.links.slice(0, 10).map(it => (
                  <li key={`${it.a}-${it.b}`}>
                    <button onClick={() => choosePair(it.a, it.b)}>
                      <span>{nameOf(it.a)} and {nameOf(it.b)}{isNew(it) && <span className="sky-new-tag"> new</span>}</span><span className="load-text">{it.count}</span>
                    </button>
                  </li>
                ))}
              </ol>
            </section>
          }

          {!searching && !selection && fresh.size > 0 &&
            <section aria-label="New pairs this period">
              <h3>New pairs this period</h3>
              <p className="muted">First beatmap together in {period}</p>
              <ol className="sky-list">
                {freshLinks.slice(0, 10).map(it => (
                  <li key={`${it.a}-${it.b}`}>
                    <button onClick={() => choosePair(it.a, it.b)}>
                      <span>{nameOf(it.a)} and {nameOf(it.b)}<span className="muted sky-since"> since {DATE.format(first.get(pairKey(it.a, it.b)))}</span></span>
                      <span className="load-text">{it.count}</span>
                    </button>
                  </li>
                ))}
              </ol>
            </section>
          }
        </aside>
      </div>
      <p className="constellation-info muted">
        Scroll or pinch to zoom, drag to look around. Everyone sits near the {BACKBONE} they ranked with most, which are the lines.
        Bigger is more ranked beatmaps, thicker is more together.
        {fresh.size > 0 && " Dashed lines are pairs who ranked their first beatmap together in this period."}
        {" "}Select someone to see everyone they ranked with.
      </p>
      <Table head={["Pair", "Modes", "Ranked together"]} rows={data.links.slice(0, 40).map(it =>
        [`${nameOf(it.a)} and ${nameOf(it.b)}`, modeNames(it.modes), it.count])}/>
    </figure>
  )
}

/** A group by its most active: "Mira, Amir and 12 more" */
function groupName(members: Star[]) {
  const names = members.slice(0, 2).map(it => displayName(it.user))
  return members.length > 2 ? `${names.join(", ")} and ${members.length - 2} more` : names.join(" and ")
}

/** "Up to Nov 2026", "Up to the week of 3 Nov" */
function stepLabel(label: string) {
  return label.startsWith("Week") ? `Up to the ${label[0].toLowerCase()}${label.slice(1)}` : `Up to ${label}`
}
