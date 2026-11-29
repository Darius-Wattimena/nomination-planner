import {describe, expect, it} from "vitest";
import {Gamemode} from "../models/Types";
import {beatmap, bn, mode} from "../test/builders";
import {median, newcomersIn, startModes, stillRanking} from "./newcomers";
import {customRange, resolve} from "./range";

const {Osu, Taiko} = Gamemode
const veteran = bn("1"), fresh = bn("2"), later = bn("3", Taiko)
const ranked = (osuId: string, date: string, modes = [mode(Osu, [veteran, true], [fresh, true])]) =>
  beatmap({osuId, dateRanked: date, gamemodes: modes})

const maps = [
  ranked("10", "2025-01-10T12:00:00Z", [mode(Osu, [veteran, true])]),
  // The first of fresh, with the veteran
  ranked("11", "2025-03-01T12:00:00Z"),
  ranked("12", "2025-04-01T12:00:00Z", [mode(Osu, [fresh, true])]),
  // After their first 6 months
  ranked("13", "2025-10-01T12:00:00Z", [mode(Osu, [fresh, true])]),
  ranked("14", "2025-11-05T12:00:00Z", [mode(Osu, [veteran, true]), mode(Taiko, [later, true])])
]
const year = resolve(customRange("2025-02-01", "2025-12-31"))

describe("newcomers", () => {
  it("finds who started in the range, the most recent first, with their start", () => {
    const list = newcomersIn(maps, year)

    expect(list.map(it => it.user.osuId)).toEqual(["3", "2"])
    const first = list[1]
    expect(first.first).toEqual(new Date("2025-03-01T12:00:00Z"))
    expect(first.modes).toEqual([Osu])
    expect(first.partners.map(it => it.osuId)).toEqual(["1"])
    expect(first.firstMonths).toBe(2)
    expect(first.ranked).toBe(3)
    expect(first.settled).toBe(true)
    expect(list[0].settled).toBe(false)
    expect(list[0].partners).toEqual([])
  })

  it("only looks at one mode when asked", () => {
    expect(newcomersIn(maps, year, Taiko).map(it => it.user.osuId)).toEqual(["3"])
  })

  it("counts the modes they started in and who is still ranking", () => {
    const list = newcomersIn(maps, year)
    expect(startModes(list).filter(it => it.count > 0)).toEqual([{mode: Osu, count: 1}, {mode: Taiko, count: 1}])
    // Taiko started less than 3 months before the end, fresh ranked something in the last 3 months
    expect(stillRanking(list, year)).toEqual({eligible: 1, active: 1, share: 1})
  })

  it("takes the middle value", () => {
    expect(median([5, 1, 3])).toBe(3)
    expect(median([4, 1, 3, 2])).toBe(2.5)
    expect(median([])).toBeUndefined()
  })
})
