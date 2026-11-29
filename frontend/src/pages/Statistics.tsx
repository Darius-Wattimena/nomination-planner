import {lazy, Suspense, useMemo} from "react";
import {useSearchParams} from "react-router";
import {GAMEMODE_NAMES} from "../Constants";
import {useRanked} from "../resources/ranked";
import Columns from "../stats/Columns";
import {firstsOf, network, rankedDate, summarize} from "../stats/stats";
import type {Unit} from "../stats/range";
import {useScope} from "../stats/useScope";
import {autoUnit, buckets, count, dailyAverage, parseRange, unitFor, UNITS} from "../stats/range";
import RangeControl from "../stats/RangeControl";
import {Figures, Highlights, YearTable} from "../stats/Years";
import Multiples from "../stats/Multiples";
import {modeParam} from "../utils/query";
import {boards, scores} from "../stats/boards";
import {ModeSwitch} from "../ui/ModeIcon";
import PageHeader from "../ui/PageHeader";
import {EmptyState, Loading} from "../ui/States";

// Only loaded for the tab that shows them
const Constellation = lazy(() => import("../stats/Constellation"))
const Leaderboards = lazy(() => import("../stats/Leaderboards"))
const Community = lazy(() => import("../stats/CommunityTab"))
const Newcomers = lazy(() => import("../stats/NewcomersTab"))

const TABS = [
  {id: "overview", label: "Overview"},
  {id: "community", label: "Community"},
  {id: "newcomers", label: "Newcomers"},
  {id: "constellation", label: "Constellation"},
  {id: "leaderboards", label: "Leaderboards"}
]

export default function Statistics() {
  const {maps, error, retry} = useRanked()
  const [params, setParams] = useSearchParams()
  const tab = TABS.find(it => it.id === params.get("view"))?.id ?? "overview"
  const chosen = modeParam(params.get("mode"))
  const mode = chosen === "all" ? undefined : chosen
  const years = useMemo(() => Array.from(new Set((maps ?? []).map(it => rankedDate(it)?.getFullYear()).filter((it): it is number => !!it))).sort((a, b) => b - a), [maps])
  const key = parseRange(params.get("range"), params.get("period"))
  const year = /^[0-9]{4}$/.test(key) ? Number(key) : undefined

  function update(changes: {view?: string, range?: string, unit?: string, mode?: string}) {
    const next = new URLSearchParams(params)
    // The old name of the range
    if (changes.range) next.delete("period")
    Object.entries(changes).forEach(([key, value]) => value === "" || ["overview", "12m"].includes(value) || (key === "mode" && value === "all") ? next.delete(key) : next.set(key, value))
    setParams(next, {replace: true})
  }

  // The same range, mode and beatmaps the tabs that compare with the period before use
  const {range, before, ofMode, scope, previousScope} = useScope()
  const unit = unitFor(range, UNITS.find(it => it === params.get("unit")))
  // Worked out for the tab that shows it
  const stars = useMemo(() => tab === "constellation" ? network(scope, mode) : undefined, [tab, scope, mode])
  const list = useMemo(() => buckets(range, unit), [range, unit])
  const columns = useMemo(() => count(list, scope, rankedDate), [list, scope])
  const trend = useMemo(() => unit === "day" ? dailyAverage(range, ofMode, rankedDate) : undefined, [unit, range, ofMode])
  const firsts = useMemo(() => firstsOf(maps ?? []), [maps])
  const ranking = useMemo(() => tab === "leaderboards" ? boards(scores(scope, firsts, mode)) : undefined, [tab, scope, firsts, mode])

  const summary = useMemo(() => summarize(scope, firsts, mode), [scope, firsts, mode])
  const earlier = useMemo(() => previousScope && summarize(previousScope, firsts, mode), [previousScope, firsts, mode])
  const undated = useMemo(() => ofMode.filter(it => !rankedDate(it)).length, [ofMode])
  const what = mode ? GAMEMODE_NAMES[mode] : "all modes"

  return (
    <div className="page">
      <PageHeader title="Statistics" subtitle="Beatmaps that were ranked through the planner, not all of osu!">
        <div className="button-row">
          <ModeSwitch selected={mode} onChange={it => update({mode: it ?? "all"})}/>
          <RangeControl range={range} years={years} unit={unit} onRange={it => update({range: it})}
                        onUnit={(it: Unit) => update({unit: it === autoUnit(range) ? "" : it})}/>
        </div>
      </PageHeader>

      <nav className="tabs" aria-label="Statistics">
        {TABS.map(it => <button key={it.id} aria-current={tab === it.id ? "page" : undefined} onClick={() => update({view: it.id})}>{it.label}</button>)}
      </nav>

      {error && <p className="alert alert-error" role="alert">Could not load the statistics. <button className="link" onClick={retry}>Try again</button></p>}
      {!maps && !error && <Loading/>}
      {maps && scope.length === 0 && <EmptyState title="Nothing ranked here yet"><p className="muted">Try another mode or period.</p></EmptyState>}
      {scope.length > 0 &&
        <>
          {tab === "overview" && <>
          <Figures summary={summary} before={earlier} than={before?.label}/>

          <section className="stat">
            <h2>Ranked per {unit}</h2>
            <p className="muted">{range.label}, {mode ? what : "all modes, a hybrid counts once"}{undated > 0 && key === "all" && `. ${undated} without a known date are left out`}</p>
            <Columns columns={columns} unit="ranked" label={`Ranked beatmaps per ${unit}, ${what}`} line={trend}/>
          </section>
          {!mode && <Multiples maps={scope} list={list} unit={unit}/>}
          {year && <Highlights maps={scope} all={ofMode} year={year} mode={mode}/>}
          {key === "all" && years.length > 1 && <YearTable maps={ofMode} firsts={firsts} years={years} mode={mode} onPick={it => {
            update({range: String(it)})
            window.scrollTo({top: 0})
          }}/>}

          </>}
          {tab === "community" && <Suspense fallback={<Loading/>}>
            <Community scope={scope} all={ofMode} debuts={firsts} range={range} list={list} unit={unit} before={before} mode={mode}/>
          </Suspense>}

          {tab === "newcomers" && <Suspense fallback={<Loading/>}>
            <Newcomers all={ofMode} range={range} list={list} unit={unit} before={before} mode={mode}/>
          </Suspense>}

          {tab === "constellation" && <section className="stat">
            <h2>Constellation</h2>
            <p className="muted">Who ranked beatmaps together, placed near those they ranked with most. {range.label}</p>
            {stars && <Suspense fallback={<Loading/>}><Constellation key={`${mode}-${key}`} data={stars}/></Suspense>}
          </section>}

          {tab === "leaderboards" && <section className="stat">
            <h2>Leaderboards</h2>
            <p className="muted">Different ways to stand out. {range.label}{mode && `, ${what}`}</p>
            {ranking && <Suspense fallback={<Loading/>}><Leaderboards boards={ranking}/></Suspense>}
          </section>}

        </>
      }
    </div>
  )
}
