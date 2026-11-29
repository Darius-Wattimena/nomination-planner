import type {FormEvent} from "react";
import {useState} from "react";
import {GAMEMODE_NAMES, GAMEMODES} from "../Constants";
import type {Corrections, CorrectionsApplied, FilledIn, Gamemode, NominatorModes, RestrictedPerson, ReviewPerson, UnsureBeatmap} from "../models/Types";
import Api from "../resources/Api";
import {problemOf, request, useQuery} from "../resources/client";
import Cover from "../ui/Cover";
import ModeIcon from "../ui/ModeIcon";

const SHOWN = 10

/** The ranked beatmaps of which it isn't sure who nominated which mode, for the NAT to tell */
export function UnsureNominators() {
  const {data, error, loading, reload} = useQuery<UnsureBeatmap[]>(Api.fetchUnsureBeatmaps())
  const nominators = useQuery<NominatorModes[]>(Api.fetchNominatorModes())
  // Done ones leave the list without asking for all of it again
  const [done, setDone] = useState<string[]>([])
  const [shown, setShown] = useState(SHOWN)
  const [nominatorsShown, setNominatorsShown] = useState(SHOWN)
  const [filling, setFilling] = useState(false)
  const [filled, setFilled] = useState<FilledIn>()
  const [failed, setFailed] = useState<string>()
  const left = (data ?? []).filter(it => !done.includes(it.osuId))

  function refresh(result: FilledIn) {
    setFilled(result)
    setDone([])
    reload()
    nominators.reload()
  }

  async function fillIn() {
    setFilling(true)
    setFailed(undefined)
    try {
      refresh(await request<FilledIn>(Api.fillInUnsureBeatmaps()))
    } catch (error) {
      setFailed(problemOf(error) ?? "Could not fill them in.")
    } finally {
      setFilling(false)
    }
  }

  return (
    <section className="card review">
      <h2>Unsure nominators</h2>
      <p className="muted">Ranked beatmaps with several modes from before osu! kept which mode a nomination was for. Fill in automatically puts each nominator on every mode of the beatmap they nominate, going by the modes of all the beatmaps with one mode they nominated. Below are the nominators to look at: unknown ones, and those counted as nominating several modes, which may be a hybrid nominator or a stray beatmap. The beatmaps after that can be set one by one.</p>
      <div className="button-row">
        <button className="button button-primary" disabled={filling} onClick={() => void fillIn()}>{filling ? "Filling in…" : "Fill in automatically"}</button>
      </div>
      <div role="status">
        {failed && <p className="alert alert-error">{failed}</p>}
        {filled && <p className="alert alert-success">{filled.changed} {filled.changed === 1 ? "beatmap" : "beatmaps"} filled in, {filled.resolved} of them complete. {filled.left} unsure left.</p>}
      </div>

      {nominators.data && nominators.data.length > 0 && <>
        <h3>Nominators</h3>
        <p className="muted">Unknown ones first, then those on the most unsure beatmaps. Pick every mode they nominated, more than one for a hybrid nominator, and save. That fills in all their unsure beatmaps.</p>
        <ul className="review-list">
          {nominators.data.slice(0, nominatorsShown).map(it => <Nominator key={`${it.osuId}-${it.gamemodes.join()}`} nominator={it} onConfirmed={refresh}/>)}
        </ul>
        {nominators.data.length > nominatorsShown && <button className="link review-more" onClick={() => setNominatorsShown(nominatorsShown + SHOWN)}>Show {Math.min(SHOWN, nominators.data.length - nominatorsShown)} more of {nominators.data.length}</button>}
      </>}

      <h3>Beatmaps</h3>
      {error && <p className="alert alert-error">Could not load them. <button className="link" onClick={reload}>Try again</button></p>}
      {loading && !data && <p className="muted"><span className="spinner"/>Loading…</p>}
      {data && <p>{left.length === 0 ? "Nothing left to look at." : `${left.length} ${left.length === 1 ? "beatmap" : "beatmaps"} left`}</p>}
      <ul className="review-list">
        {left.slice(0, shown).map(it => <Unsure key={`${it.osuId}-${JSON.stringify(it.gamemodes)}`} beatmap={it} onDone={() => setDone(list => [...list, it.osuId])}/>)}
      </ul>
      {left.length > shown && <button className="link review-more" onClick={() => setShown(shown + SHOWN)}>Show {Math.min(SHOWN, left.length - shown)} more</button>}
    </section>
  )
}

function Nominator({nominator, onConfirmed}: {nominator: NominatorModes, onConfirmed: (result: FilledIn) => void}) {
  const [picked, setPicked] = useState<Gamemode[]>(nominator.gamemodes)
  const [saving, setSaving] = useState(false)
  const [failed, setFailed] = useState<string>()
  const single = nominator.single.map(it => `${GAMEMODE_NAMES[it.gamemode]} ${it.count}`).join(", ")
  const changed = picked.length !== nominator.gamemodes.length || picked.some(it => !nominator.gamemodes.includes(it))

  async function save() {
    setSaving(true)
    setFailed(undefined)
    try {
      onConfirmed(await request<FilledIn>(Api.confirmNominatorModes(nominator.osuId, GAMEMODES.filter(it => picked.includes(it)))))
    } catch (error) {
      setFailed(problemOf(error) ?? "Could not save it.")
      setSaving(false)
    }
  }

  return (
    <li className="unknown-item">
      <div>
        <a href={`https://osu.ppy.sh/users/${nominator.osuId}`} target="_blank" rel="noreferrer"><strong>{name(nominator)}</strong></a>
        <span className="muted"> on {nominator.beatmaps} unsure {nominator.beatmaps === 1 ? "beatmap" : "beatmaps"}{nominator.confirmed && ", confirmed"}</span>
        <div className="muted">{single ? `Beatmaps with one mode: ${single}` : "No beatmaps with one mode"}</div>
      </div>
      <div className="chips" role="group" aria-label={`The modes ${nominator.username} nominated`}>
        {GAMEMODES.map(mode => (
          <button key={mode} className="chip" aria-pressed={picked.includes(mode)} disabled={saving}
                  onClick={() => setPicked(picked.includes(mode) ? picked.filter(it => it !== mode) : [...picked, mode])}>
            <ModeIcon mode={mode}/>{GAMEMODE_NAMES[mode]}
          </button>
        ))}
        <button className="button button-primary" disabled={saving || picked.length === 0 || (!changed && nominator.confirmed)} onClick={() => void save()}>Save</button>
      </div>
      {failed && <p className="field-error">{failed}</p>}
    </li>
  )
}

function Unsure({beatmap, onDone}: {beatmap: UnsureBeatmap, onDone: () => void}) {
  const [picked, setPicked] = useState<Record<string, string[]>>(() =>
    Object.fromEntries(beatmap.gamemodes.map(it => [it.gamemode, it.nominators])))
  const [saving, setSaving] = useState(false)
  const [failed, setFailed] = useState<string>()
  const ranked = beatmap.dateRanked && new Date(beatmap.dateRanked).toLocaleDateString("en-GB", {day: "numeric", month: "short", year: "numeric"})

  function toggle(mode: Gamemode, person: string) {
    const current = picked[mode] ?? []
    const next = current.includes(person) ? current.filter(it => it !== person) : [...current, person]
    setPicked({...picked, [mode]: next})
  }

  async function confirm() {
    setSaving(true)
    setFailed(undefined)
    try {
      await request(Api.resolveUnsureBeatmap(beatmap.osuId, beatmap.gamemodes.map(it => ({gamemode: it.gamemode, nominators: picked[it.gamemode] ?? []}))))
      onDone()
    } catch (error) {
      setFailed(problemOf(error) ?? "Could not save it.")
      setSaving(false)
    }
  }

  return (
    <li className="review-item">
      <a className="map-thumb" href={`https://osu.ppy.sh/beatmapsets/${beatmap.osuId}`} target="_blank" rel="noreferrer" aria-label={`Open ${beatmap.title} on osu!`}>
        <Cover id={beatmap.osuId} size="card"/>
      </a>
      <div className="review-body">
        <div>
          <a href={`https://osu.ppy.sh/beatmapsets/${beatmap.osuId}`} target="_blank" rel="noreferrer"><strong>{beatmap.artist} - {beatmap.title}</strong></a>
          <span className="muted"> by {beatmap.mapper}{ranked && `, ranked ${ranked}`}</span>
        </div>
        {beatmap.gamemodes.map(mode => (
          <div key={mode.gamemode} className="review-mode" role="group" aria-label={`Who nominated ${GAMEMODE_NAMES[mode.gamemode]}`}>
            <span className="review-mode-name"><ModeIcon mode={mode.gamemode}/>{GAMEMODE_NAMES[mode.gamemode]}</span>
            <span className="chips">
              {beatmap.nominators.map(person => (
                <button key={person.osuId} className="chip" aria-pressed={(picked[mode.gamemode] ?? []).includes(person.osuId)} disabled={saving} onClick={() => toggle(mode.gamemode, person.osuId)}>
                  {name(person)}
                </button>
              ))}
              {(picked[mode.gamemode] ?? []).length === 0 && <span className="muted">Nobody known</span>}
            </span>
          </div>
        ))}
        {failed && <p className="field-error">{failed}</p>}
        <div className="button-row">
          <button className="button button-primary" disabled={saving} onClick={() => void confirm()}>Confirm</button>
        </div>
      </div>
    </li>
  )
}

function name(person: ReviewPerson) {
  return person.restricted ? `${person.username} (restricted)` : person.username
}

/** Restricted users, whose name osu! no longer tells, for the NAT to give the name they had */
export function RestrictedUsers() {
  const {data, error, loading, reload} = useQuery<RestrictedPerson[]>(Api.fetchRestrictedUsers())

  return (
    <section className="card review">
      <h2>Restricted users</h2>
      <p className="muted">osu! doesn't tell the name of a restricted user, so the planner may only know them as RESTRICTED. Give the name they had, and the planner keeps it. Those without a name are first.</p>
      {error && <p className="alert alert-error">Could not load them. <button className="link" onClick={reload}>Try again</button></p>}
      {loading && !data && <p className="muted"><span className="spinner"/>Loading…</p>}
      {data?.length === 0 && <p className="muted">There are no restricted users.</p>}
      <ul className="restricted-list">
        {data?.map(it => <Restricted key={it.osuId} person={it}/>)}
      </ul>
    </section>
  )
}

function Restricted({person}: {person: RestrictedPerson}) {
  const [username, setUsername] = useState(person.username === "RESTRICTED" ? "" : person.username)
  const [saved, setSaved] = useState(person.username)
  const [saving, setSaving] = useState(false)
  const [failed, setFailed] = useState<string>()

  async function submit(event: FormEvent) {
    event.preventDefault()
    setSaving(true)
    setFailed(undefined)
    try {
      const answer = await request<ReviewPerson>(Api.nameRestrictedUser(person.osuId, username))
      setSaved(answer.username)
    } catch (error) {
      setFailed(problemOf(error) ?? "Could not save it.")
    } finally {
      setSaving(false)
    }
  }

  return (
    <li>
      <form className="restricted-item" onSubmit={submit}>
        <a href={`https://osu.ppy.sh/users/${person.osuId}`} target="_blank" rel="noreferrer">{person.osuId}</a>
        <input aria-label={`Name of ${person.osuId}`} value={username} placeholder="The name they had" maxLength={32} disabled={saving} onChange={event => setUsername(event.target.value)}/>
        <button className="button" disabled={saving || username.trim() === "" || username.trim() === saved}>Save</button>
        {failed && <span className="field-error">{failed}</span>}
      </form>
      {person.beatmaps.length > 0 &&
        <details className="restricted-beatmaps">
          <summary>{person.beatmaps.length} {person.beatmaps.length === 1 ? "beatmap" : "beatmaps"} they nominated or mapped</summary>
          <ul>
            {person.beatmaps.map(it => (
              <li key={it.osuId}>
                <a href={`https://osu.ppy.sh/beatmapsets/${it.osuId}`} target="_blank" rel="noreferrer">{it.artist} - {it.title}</a>
                <span className="muted"> {it.mapped ? "mapped" : "nominated"}, {it.status.toLowerCase()}</span>
              </li>
            ))}
          </ul>
        </details>
      }
    </li>
  )
}

const plural = (count: number, one: string, many = `${one}s`) => `${count} ${count === 1 ? one : many}`

/** Reads an export of corrections, `undefined` when the file isn't one */
function parseCorrections(text: string): Corrections | undefined {
  try {
    const parsed: Partial<Corrections> = JSON.parse(text)
    if (!Array.isArray(parsed.confirmed) && !Array.isArray(parsed.beatmaps) && !Array.isArray(parsed.restricted)) return undefined
    return {confirmed: parsed.confirmed ?? [], beatmaps: parsed.beatmaps ?? [], restricted: parsed.restricted ?? []}
  } catch {
    return undefined
  }
}

/** Carries the corrections of the NAT over to another planner, like from beta to production */
export function NatCorrections() {
  const [downloading, setDownloading] = useState(false)
  const [chosen, setChosen] = useState<Corrections>()
  const [applying, setApplying] = useState(false)
  const [applied, setApplied] = useState<CorrectionsApplied>()
  const [failed, setFailed] = useState<string>()

  async function download() {
    setDownloading(true)
    setFailed(undefined)
    try {
      const blob = await request<Blob>(Api.exportCorrections())
      const link = document.createElement("a")
      link.href = URL.createObjectURL(blob)
      link.download = `planner-corrections-${new Date().toISOString().slice(0, 10)}.json`
      link.click()
      URL.revokeObjectURL(link.href)
    } catch (error) {
      setFailed(problemOf(error) ?? "The corrections could not be downloaded.")
    } finally {
      setDownloading(false)
    }
  }

  async function choose(file: File | undefined) {
    setChosen(undefined)
    setApplied(undefined)
    setFailed(undefined)
    if (!file) return
    const corrections = parseCorrections(await file.text())
    if (corrections) setChosen(corrections)
    else setFailed("This isn't a file of corrections.")
  }

  async function apply() {
    if (!chosen) return
    setApplying(true)
    setFailed(undefined)
    try {
      setApplied(await request<CorrectionsApplied>(Api.importCorrections(chosen)))
      setChosen(undefined)
    } catch (error) {
      setFailed(problemOf(error) ?? "The corrections could not be applied.")
    } finally {
      setApplying(false)
    }
  }

  return (
    <section className="card review">
      <h2>NAT corrections</h2>
      <p className="muted">The modes you confirmed, the beatmaps you set by hand and the names of restricted users. Download them here and upload them on another planner, like beta or production, to apply them there too.</p>
      <div className="button-row">
        <button className="button" disabled={downloading} onClick={() => void download()}>{downloading ? "Downloading…" : "Download corrections"}</button>
      </div>
      <label className="field">
        <span>Corrections to upload</span>
        <input type="file" accept=".json,application/json" disabled={applying} onChange={event => void choose(event.target.files?.[0])}/>
      </label>
      {chosen &&
        <div className="button-row">
          <p>{plural(chosen.confirmed.length, "person", "people")} with confirmed modes, {plural(chosen.beatmaps.length, "beatmap")} set by hand, {plural(chosen.restricted.length, "restricted user")} named.</p>
          <button className="button button-primary" disabled={applying} onClick={() => void apply()}>{applying ? "Applying…" : "Apply"}</button>
        </div>
      }
      <div role="status">
      {applied &&
        <p className="alert alert-success">
          Applied: {plural(applied.confirmed, "person", "people")} confirmed, {plural(applied.beatmaps, "beatmap")} set, {plural(applied.named, "restricted user")} named.
          {applied.beatmapsSkipped > 0 && ` ${plural(applied.beatmapsSkipped, "beatmap")} left as they were, as they're no longer unsure here.`}
          {applied.namedSkipped > 0 && ` ${plural(applied.namedSkipped, "user")} not named, as they aren't restricted here.`}
          {` ${plural(applied.filled.left, "unsure beatmap")} left.`}
        </p>
      }
      {failed && <p className="alert alert-error">{failed}</p>}
      </div>
    </section>
  )
}
