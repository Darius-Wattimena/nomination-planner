import type {FormEvent} from "react";
import {useState} from "react";
import {GAMEMODE_NAMES} from "../Constants";
import type {FilledIn, Gamemode, RestrictedPerson, ReviewPerson, UnknownNominator, UnsureBeatmap} from "../models/Types";
import Api from "../resources/Api";
import {problemOf, request, useQuery} from "../resources/client";
import Cover from "../ui/Cover";
import ModeIcon from "../ui/ModeIcon";

const SHOWN = 10

/** The ranked beatmaps of which it isn't sure who nominated which mode, for the NAT to tell */
export function UnsureNominators() {
  const {data, error, loading, reload} = useQuery<UnsureBeatmap[]>(Api.fetchUnsureBeatmaps())
  const unknown = useQuery<UnknownNominator[]>(Api.fetchUnknownNominators())
  // Done ones leave the list without asking for all of it again
  const [done, setDone] = useState<string[]>([])
  const [shown, setShown] = useState(SHOWN)
  const [filling, setFilling] = useState(false)
  const [filled, setFilled] = useState<FilledIn>()
  const [failed, setFailed] = useState<string>()
  const left = (data ?? []).filter(it => !done.includes(it.osuId))

  function refresh(result: FilledIn) {
    setFilled(result)
    setDone([])
    reload()
    unknown.reload()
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
      <p className="muted">Ranked beatmaps with several modes from before osu! kept which mode a nomination was for. Fill in automatically puts each nominator on the one mode they nominated then, from the groups they were in or the beatmaps with one mode they nominated that year. Who is still unknown is listed below to confirm by hand, the beatmaps after that can be set one by one.</p>
      <div className="button-row">
        <button className="button button-primary" disabled={filling} onClick={() => void fillIn()}>{filling ? "Filling in…" : "Fill in automatically"}</button>
      </div>
      <div role="status">
        {failed && <p className="alert alert-error">{failed}</p>}
        {filled && <p className="alert alert-success">{filled.changed} {filled.changed === 1 ? "beatmap" : "beatmaps"} filled in, {filled.resolved} of them complete. {filled.left} unsure left.</p>}
      </div>

      {unknown.data && unknown.data.length > 0 && <>
        <h3>Who nominated what mode?</h3>
        <p className="muted">Nominators of whom it isn't known which one mode they nominated in a year, most beatmaps first. Picking a mode fills in all their unsure beatmaps of that year.</p>
        <ul className="review-list">
          {unknown.data.slice(0, SHOWN).map(it => <Unknown key={`${it.osuId}-${it.year}`} nominator={it} onConfirmed={refresh}/>)}
        </ul>
        {unknown.data.length > SHOWN && <p className="muted">And {unknown.data.length - SHOWN} more after these.</p>}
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

function Unknown({nominator, onConfirmed}: {nominator: UnknownNominator, onConfirmed: (result: FilledIn) => void}) {
  const [saving, setSaving] = useState(false)
  const [failed, setFailed] = useState<string>()
  const single = nominator.single.map(it => `${GAMEMODE_NAMES[it.gamemode]} ${it.count}`).join(", ")

  async function confirm(gamemode: Gamemode) {
    setSaving(true)
    setFailed(undefined)
    try {
      onConfirmed(await request<FilledIn>(Api.confirmNominatorMode(nominator.osuId, nominator.year, gamemode)))
    } catch (error) {
      setFailed(problemOf(error) ?? "Could not save it.")
      setSaving(false)
    }
  }

  return (
    <li className="unknown-item">
      <div>
        <a href={`https://osu.ppy.sh/users/${nominator.osuId}`} target="_blank" rel="noreferrer"><strong>{name(nominator)}</strong></a>
        <span className="muted"> in {nominator.year}, on {nominator.beatmaps} unsure {nominator.beatmaps === 1 ? "beatmap" : "beatmaps"}</span>
        <div className="muted">{single ? `Beatmaps with one mode that year: ${single}` : "No beatmaps with one mode that year"}</div>
      </div>
      <div className="chips" role="group" aria-label={`The one mode ${nominator.username} nominated in ${nominator.year}`}>
        {nominator.gamemodes.map(mode => (
          <button key={mode} className="chip" disabled={saving} onClick={() => void confirm(mode)}><ModeIcon mode={mode}/>Only {GAMEMODE_NAMES[mode]}</button>
        ))}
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
    const next = current.includes(person) ? current.filter(it => it !== person) : [...current, person].slice(-2)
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
