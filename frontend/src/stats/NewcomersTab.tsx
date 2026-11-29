import {useMemo, useState} from "react";
import {Link} from "react-router";
import {GAMEMODE_NAMES} from "../Constants";
import type {Beatmap, Gamemode} from "../models/Types";
import ModeIcon from "../ui/ModeIcon";
import {displayName} from "../utils/users";
import Columns from "./Columns";
import {firstNominations, newcomers, retention, WORKLOAD_BINS} from "./community";
import Delta from "./Delta";
import type {Newcomer} from "./newcomers";
import {FIRST_MONTHS, median, newcomersIn, startModes, stillRanking} from "./newcomers";
import type {Bucket, TimeRange, Unit} from "./range";
import "./communitySpeed.css";

interface NewcomersProps {
  /** In the mode, of all time */
  all: Beatmap[]
  range: TimeRange
  /** The buckets of the range */
  list: Bucket[]
  unit: Unit
  /** The range to compare to */
  before?: TimeRange
  mode?: Gamemode
}

const percent = (value: number | undefined) => value === undefined ? "–" : `${Math.round(value * 100)}%`
const day = (date: Date) => date.toLocaleDateString("en", {day: "numeric", month: "short", year: "numeric"})
/** Newcomers shown before "Show all" */
const SHOWN = 20

/** Who started nominating, how they started, and whether they stay */
export default function NewcomersTab({all, range, list, unit, before, mode}: NewcomersProps) {
  const firsts = useMemo(() => firstNominations(all, mode), [all, mode])
  const fresh = useMemo(() => newcomers(list, firsts), [list, firsts])
  const people = useMemo(() => newcomersIn(all, range, mode), [all, range, mode])
  const earlier = useMemo(() => before ? newcomersIn(all, before, mode) : undefined, [all, before, mode])
  const settled = useMemo(() => people.filter(it => it.settled), [people])
  const typical = median(settled.map(it => it.firstMonths))
  const staying = stillRanking(people, range)
  // At the end of the range, so a past year shows how it was then
  const kept = useMemo(() => retention(all, firsts, mode, range.to), [all, firsts, mode, range])
  const spread = useMemo(() => {
    const columns = WORKLOAD_BINS.map(it => ({key: it.short, short: it.short, label: it.label, value: 0}))
    settled.forEach(it => columns[WORKLOAD_BINS.findLastIndex(bin => it.firstMonths >= bin.from)].value++)
    return columns
  }, [settled])
  const modes = mode ? undefined : startModes(people)

  return (
    <>
      <dl className="figures">
        <div><dt>{people.length === 1 ? "newcomer" : "newcomers"}</dt><dd>{people.length}<Delta value={people.length} before={earlier?.length} than={before?.label}/></dd></div>
        <div><dt>still ranking</dt><dd>{percent(staying.share)}</dd></div>
        <div><dt>ranked in their first {FIRST_MONTHS} months, typically</dt><dd>{typical === undefined ? "–" : Math.round(typical)}</dd></div>
      </dl>
      <p className="muted">Nominators with their first ranked nomination ever in this period. Still ranking: of those who started 3 months or more before its end, those with something ranked in its last 3 months. {range.label}{mode ? `, ${GAMEMODE_NAMES[mode]}` : ""}.</p>

      <section className="stat">
        <h2>Newcomers per {unit}</h2>
        <p className="muted">Nominators with their first ranked nomination ever that {unit}.</p>
        <Columns columns={fresh} unit="newcomers" label={`Nominators with their first ranked nomination per ${unit}`} height={180}/>
      </section>

      <div className="stat-pair">
        <section className="stat">
          <h2>Their first {FIRST_MONTHS} months</h2>
          <p className="muted">Newcomers of this period whose first {FIRST_MONTHS} months are over, by how many ranked nominations they had in them.</p>
          {settled.length > 0
            ? <Columns columns={spread} unit="newcomers" label={`Newcomers by their ranked nominations in their first ${FIRST_MONTHS} months`} height={180}/>
            : <p className="muted">Nobody of this period is that far yet.</p>
          }
        </section>
        <section className="stat">
          <h2>Staying around</h2>
          <p className="muted">Of all nominators who started 6 months or more before the end of the period, those with something ranked in its last 3 months.</p>
          <dl className="figures">
            <div><dt>still ranking</dt><dd>{percent(kept.share)}</dd></div>
            <div><dt>of {kept.eligible} nominators</dt><dd>{kept.retained}</dd></div>
          </dl>
          {modes &&
            <>
              <h3>Where they started</h3>
              <p className="muted">The modes of the first ranked nomination of this period's newcomers.</p>
              <dl className="figures cs-modes">
                {modes.map(it => (
                  <div key={it.mode}><dt><ModeIcon mode={it.mode}/>{GAMEMODE_NAMES[it.mode]}</dt><dd>{it.count}</dd></div>
                ))}
              </dl>
            </>
          }
        </section>
      </div>

      <section className="stat">
        <h2>Who joined</h2>
        <p className="muted">The newest first, with who they ranked their first beatmap with.</p>
        <NewcomerList people={people}/>
      </section>
    </>
  )
}

function NewcomerList({people}: {people: Newcomer[]}) {
  const [all, setAll] = useState(false)
  if (people.length === 0) return <p className="muted">Nobody started in this period.</p>
  const shown = all ? people : people.slice(0, SHOWN)
  return (
    <>
      <ul className="nc-list">
        {shown.map(it => (
          <li key={it.user.osuId}>
            <span className="nc-who">
              <Link to={`/team?user=${it.user.osuId}`}>{displayName(it.user)}</Link>
              <span className="nc-modes">{it.modes.map(mode => <ModeIcon key={mode} mode={mode}/>)}</span>
            </span>
            <span className="muted">
              First {day(it.first)}{it.partners.length > 0 && <> with {it.partners.map((partner, index) => (
                <span key={partner.osuId}>{index > 0 && ", "}<Link to={`/team?user=${partner.osuId}`}>{displayName(partner)}</Link></span>
              ))}</>}
            </span>
            <span className="muted nc-count">{it.ranked} ranked, last {day(it.last)}</span>
          </li>
        ))}
      </ul>
      {people.length > SHOWN &&
        <button className="link" aria-expanded={all} onClick={() => setAll(!all)}>{all ? "Show fewer" : `Show all ${people.length}`}</button>
      }
    </>
  )
}
