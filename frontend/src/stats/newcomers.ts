import {GAMEMODES} from "../Constants";
import type {Beatmap, Gamemode, User} from "../models/Types";
import {monthsBack} from "./community";
import type {TimeRange} from "./range";
import {nominatorsOf, rankedDate} from "./stats";

/** How long the start of a nominator counts as their first months */
export const FIRST_MONTHS = 6

export interface Newcomer {
  user: User
  /** Their first ranked nomination */
  first: Date
  /** The modes they nominated of their first ranked beatmap */
  modes: Gamemode[]
  /** Who nominated those modes of their first ranked beatmap with them */
  partners: User[]
  /** Ranked nominations in their first months, while those are not over yet the ones so far */
  firstMonths: number
  /** Their first months are over by the end of the range */
  settled: boolean
  /** Ranked nominations up to the end of the range */
  ranked: number
  /** Their last ranked nomination up to the end of the range */
  last: Date
}

/** Who had their first ranked nomination in a range, the most recent first. A hybrid counts once. */
export function newcomersIn(maps: Beatmap[], range: TimeRange, mode?: Gamemode): Newcomer[] {
  const ranked = maps
    .map(map => ({map, date: rankedDate(map)}))
    .filter((it): it is {map: Beatmap, date: Date} => !!it.date && it.date < range.to)
    .sort((a, b) => a.date.getTime() - b.date.getTime())
  const people = new Map<string, Newcomer>()
  ranked.forEach(({map, date}) => {
    nominatorsOf(map, mode).forEach(user => {
      const known = people.get(user.osuId)
      if (known) {
        known.ranked++
        known.last = date
        if (date < monthsBack(known.first, -FIRST_MONTHS)) known.firstMonths++
        return
      }
      const own = map.gamemodes
        .filter(it => (!mode || it.gamemode === mode) && it.nominators.some(slot => slot.nominator.osuId === user.osuId))
      const partners = new Map<string, User>()
      own.flatMap(it => it.nominators).forEach(({nominator}) => {
        if (nominator.osuId !== user.osuId && nominatorsOf(map, mode).some(it => it.osuId === nominator.osuId)) partners.set(nominator.osuId, nominator)
      })
      people.set(user.osuId, {
        user,
        first: date,
        modes: GAMEMODES.filter(it => own.some(gamemode => gamemode.gamemode === it)),
        partners: Array.from(partners.values()),
        firstMonths: 1,
        settled: false,
        ranked: 1,
        last: date
      })
    })
  })
  return Array.from(people.values())
    .filter(it => it.first >= range.from && !it.user.restricted)
    .map(it => ({...it, settled: monthsBack(it.first, -FIRST_MONTHS) <= range.to}))
    .sort((a, b) => b.first.getTime() - a.first.getTime() || a.user.osuId.localeCompare(b.user.osuId))
}

/** How many newcomers started in each mode, someone who started on a hybrid counts in each of its modes */
export function startModes(newcomers: Newcomer[]) {
  return GAMEMODES.map(mode => ({mode, count: newcomers.filter(it => it.modes.includes(mode)).length}))
}

/** The middle value, `undefined` without any */
export function median(values: number[]) {
  if (values.length === 0) return undefined
  const sorted = [...values].sort((a, b) => a - b)
  const middle = Math.floor(sorted.length / 2)
  return sorted.length % 2 === 1 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2
}

/** Of the newcomers who started at least 3 months before the end of the range, how many had something ranked in its last 3 months */
export function stillRanking(newcomers: Newcomer[], range: TimeRange) {
  const recent = monthsBack(range.to, 3)
  const eligible = newcomers.filter(it => it.first < recent)
  const active = eligible.filter(it => it.last >= recent).length
  return {eligible: eligible.length, active, share: eligible.length > 0 ? active / eligible.length : undefined}
}
