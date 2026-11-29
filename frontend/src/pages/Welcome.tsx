import type {ReactNode} from "react";
import {useSearchParams} from "react-router";
import {FaPlay} from "react-icons/fa6";
import logo from "../assets/greaper.png";
import {Gamemode} from "../models/Types";
import ModeIcon from "../ui/ModeIcon";
import {useTitle} from "../ui/useTitle";
import {LoginButton, Unreachable} from "../ui/States";
import {useSessionUnreachable} from "../utils/session";

/** The one page everyone sees before logging in, wherever they arrive */
export default function Welcome({returnTo}: {returnTo?: string}) {
  // The backend sends the browser to /login?failed when logging in with osu! didn't work out
  const loginFailed = useSearchParams()[0].has("failed")
  const unreachable = useSessionUnreachable()
  // Unreachable sets its own
  useTitle(unreachable ? undefined : "Welcome")
  if (unreachable) return <Unreachable/>
  return (
    <div className="welcome">
      <header className="welcome-intro">
        <img src={logo} alt=""/>
        <h1>Nomination Planner</h1>
        <p>Plan nominations together with the other Beatmap Nominators.</p>
        <LoginButton returnTo={returnTo}/>
        {loginFailed &&
          <p className="alert alert-error" role="alert">Logging in with osu! did not work. Please try again, and contact Greaper if this keeps happening.</p>
        }
      </header>

      <ul className="welcome-examples" aria-label="What you can do">
        <Example title="See who nominates what" text="Every mode shows who plans to nominate it, and which beatmaps still need a second nominator.">
          <div className="ex-row">
            <ModeIcon mode={Gamemode.Osu}/><span className="ex-lines"><span/><span/></span>
            <span className="ex-slots"><span className="ex-slot ex-filled"/><span className="ex-slot"/></span>
          </div>
          <div className="ex-row">
            <ModeIcon mode={Gamemode.Mania}/><span className="ex-lines"><span/><span/></span>
            <span className="ex-slots"><span className="ex-slot ex-filled"/><span className="ex-slot ex-filled"/></span>
          </div>
        </Example>
        <Example title="Know what waits for you" text="Your home page lists the beatmaps that are ready for your nomination, oldest first.">
          <div className="ex-row ex-you">
            <ModeIcon mode={Gamemode.Taiko}/><span className="ex-lines"><span/><span/></span><span className="ex-tag">Your turn</span>
          </div>
          <div className="ex-row">
            <ModeIcon mode={Gamemode.Catch}/><span className="ex-lines"><span/><span/></span><span className="ex-tag ex-quiet">Qualified</span>
          </div>
        </Example>
        <Example title="Find something to nominate" text="Listen through the open beatmaps in your modes and join the ones you like.">
          <div className="ex-player">
            <span className="ex-play"><FaPlay/></span>
            <span className="ex-wave">{WAVE.map((it, index) => <span key={index} style={{height: `${it}%`}}/>)}</span>
          </div>
        </Example>
        <Example title="Look back on what got ranked" text="Statistics per mode and period, leaderboards and who ranks together.">
          <div className="ex-columns">{COLUMNS.map((it, index) => <span key={index} style={{height: `${it}%`}}/>)}</div>
        </Example>
      </ul>

      <p className="muted">
        By <a href="https://osu.ppy.sh/users/2369776">Greaper</a>, for <a href="https://osu.ppy.sh/wiki/en/People/Beatmap_Nominators">Beatmap Nominators</a>
      </p>
    </div>
  )
}

// Made up, only to give the examples a shape
const WAVE = [30, 55, 80, 45, 65, 95, 70, 40, 60, 85, 50, 35, 75, 90, 55, 30, 45, 70, 60, 40]
const COLUMNS = [40, 55, 35, 70, 60, 85, 65, 90, 75, 100]

function Example({title, text, children}: {title: string, text: string, children: ReactNode}) {
  return (
    <li className="welcome-example">
      <div className="ex-visual" aria-hidden>{children}</div>
      <h2>{title}</h2>
      <p className="muted">{text}</p>
    </li>
  )
}
