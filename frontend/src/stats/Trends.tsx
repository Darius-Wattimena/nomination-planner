import {useState} from "react";
import type {ReactNode} from "react";
import {GAMEMODE_NAMES} from "../Constants";
import {MODE_WORDS} from "../utils/query";
import {Legend} from "./Charts";
import {Table} from "./Columns";
import type {ShareColumn} from "./community";
import {shownLabels} from "./stats";
import "./analytics.css";
import "./communitySpeed.css";

/** A bucket along the bottom of a chart */
interface Slot {
  key: string
  short: string
  label: string
  current?: boolean
}

const dash = "–"
const percent = (value: number | undefined) => value === undefined ? dash : `${Math.round(value * 100)}%`

/** The frame every chart here shares: the axis, the grid lines, a hover area per bucket, a tooltip and the labels */
function Frame({slots, ticks, top, format, height, label, children, tip, overlay}: {
  slots: Slot[]
  ticks: number[]
  top: number
  format: (value: number) => string
  height: number
  label: string
  /** Drawn inside each bucket */
  children: (index: number) => ReactNode
  tip: (index: number) => ReactNode
  /** Over the whole plot, like lines */
  overlay?: ReactNode
}) {
  const [active, setActive] = useState<number>()
  const labels = shownLabels(slots.map(it => it.short))
  return (
    <>
      <div className="columns" style={{height}} role="img" aria-label={label} onPointerLeave={() => setActive(undefined)}>
        <div className="columns-axis" aria-hidden>
          {ticks.map(tick => <span key={tick} style={{bottom: `${tick / top * 100}%`}}>{format(tick)}</span>)}
        </div>
        <div className="columns-plot">
          {ticks.map(tick => <span key={tick} className="gridline" style={{bottom: `${tick / top * 100}%`}}/>)}
          {slots.map((slot, index) => (
            <span key={slot.key} className="column-hit" data-active={active === index || undefined}
                  onPointerEnter={() => setActive(index)} onPointerDown={() => setActive(index)}>
              {children(index)}
            </span>
          ))}
          {overlay}
          {active !== undefined && slots[active] &&
            <span className="tooltip" style={{left: `${(active + .5) / slots.length * 100}%`}} data-side={active < slots.length / 2 ? "right" : "left"}>
              <strong>{slots[active].label}{slots[active].current && ", so far"}</strong>
              {tip(active)}
            </span>
          }
        </div>
      </div>
      <div className="columns-labels" aria-hidden>
        {slots.map((slot, index) => <span key={slot.key}>{labels[index] ? slot.short : ""}</span>)}
      </div>
    </>
  )
}

/** Columns that are always full, split into the share of each mode. A bucket without anything is a gap. */
export function ShareColumns({columns, label, height = 200}: {columns: ShareColumn[], label: string, height?: number}) {
  const modes = columns[0]?.parts.map(it => it.mode).filter(mode => columns.some(column => column.parts.some(it => it.mode === mode && it.value > 0))) ?? []
  const share = (column: ShareColumn, value: number) => column.value > 0 ? value / column.value : undefined
  return (
    <figure className="chart">
      {modes.length > 0 && <Legend modes={modes}/>}
      <Frame slots={columns} ticks={[0, .5, 1]} top={1} format={percent} height={height} label={label}
             tip={index => {
               const column = columns[index]
               return column.value === 0 ? <span>Nothing ranked</span> : <>
                 {column.parts.filter(it => it.value > 0).map(it => <span key={it.mode}>{GAMEMODE_NAMES[it.mode]}: {percent(share(column, it.value))} ({it.value})</span>)}
               </>
             }}>
        {index => {
          const column = columns[index]
          if (column.value === 0) return null
          return (
            <span className="column-bar tr-stack" data-unfinished={column.current || undefined}>
              {column.parts.filter(it => it.value > 0).map(it => <span key={it.mode} className={`in-${MODE_WORDS[it.mode]}`} style={{flexGrow: it.value}}/>)}
            </span>
          )
        }}
      </Frame>
      <Table head={["", "Nominations", ...modes.map(it => GAMEMODE_NAMES[it])]}
             rows={columns.map(column => [column.label, column.value, ...modes.map(mode => column.value === 0 ? dash : percent(share(column, column.parts.find(it => it.mode === mode)?.value ?? 0)))])}/>
    </figure>
  )
}
