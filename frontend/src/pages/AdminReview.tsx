import type {FormEvent} from "react";
import {useState} from "react";
import {GAMEMODE_NAMES} from "../Constants";
import type {Gamemode, ReviewPerson, UnsureBeatmap} from "../models/Types";
import Api from "../resources/Api";
import {problemOf, request, useQuery} from "../resources/client";
import Cover from "../ui/Cover";
import ModeIcon from "../ui/ModeIcon";

const SHOWN = 10

/** The ranked beatmaps of which it isn't sure who nominated which mode, for the NAT to tell */
export function UnsureNominators() {
  const {data, error, loading, reload} = useQuery<UnsureBeatmap[]>(Api.fetchUnsureBeatmaps())
  // Done ones leave the list without asking for all of it again
  const [done, setDone] = useState<string[]>([])
  const [shown, setShown] = useState(SHOWN)
  const left = (data ?? []).filter(it => !done.includes(it.osuId))

  return (
    <section className="card review">
      <h2>Unsure nominators</h2>
      <p className="muted">Ranked beatmaps with several modes from before osu! kept which mode a nomination was for. Back then a beatmap often had only two nominations, so a mode may have nobody. Pick who nominated each mode, leave a mode empty when it isn't known, and confirm. The newest are first.</p>
      {error && <p className="alert alert-error">Could not load them. <button className="link" onClick={reload}>Try again</button></p>}
      {loading && !data && <p className="muted"><span className="spinner"/>Loading…</p>}
      {data && <p role="status">{left.length === 0 ? "Nothing left to look at." : `${left.length} ${left.length === 1 ? "beatmap" : "beatmaps"} left`}</p>}
      <ul className="review-list">
        {left.slice(0, shown).map(it => <Unsure key={it.osuId} beatmap={it} onDone={() => setDone(list => [...list, it.osuId])}/>)}
      </ul>
      {left.length > shown && <button className="link review-more" onClick={() => setShown(shown + SHOWN)}>Show {Math.min(SHOWN, left.length - shown)} more</button>}
    </section>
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
  const {data, error, loading, reload} = useQuery<ReviewPerson[]>(Api.fetchRestrictedUsers())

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

function Restricted({person}: {person: ReviewPerson}) {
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
    </li>
  )
}
