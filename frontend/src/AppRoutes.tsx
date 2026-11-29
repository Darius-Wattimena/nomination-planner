import type {ReactNode} from "react";
import {lazy, Suspense} from "react";
import {Link, Route, Routes, useLocation} from 'react-router';
import PageHeader from "./ui/PageHeader";
import Shell from "./ui/Shell";
import {EmptyState, Loading, Unreachable} from "./ui/States";
import {useSession, useSessionKnown, useSessionUnreachable} from "./utils/session";

const Home = lazy(() => import("./pages/Home"));
const Beatmaps = lazy(() => import("./pages/Beatmaps"));
const Discover = lazy(() => import("./pages/Discover"));
const Team = lazy(() => import("./pages/Team"));
const Statistics = lazy(() => import("./pages/Statistics"));
const Archive = lazy(() => import("./pages/Archive"));
const Admin = lazy(() => import("./pages/Admin"));
const Welcome = lazy(() => import("./pages/Welcome"));

export default function AppRoutes() {
  return (
    <Suspense fallback={<Loading/>}>
      <Routes>
        <Route element={<Shell/>}>
          <Route path="/" element={<Home/>}/>
          {/* Where the backend sends the browser back to when logging in failed, as /login?failed */}
          <Route path="/login" element={<Home/>}/>
          <Route path="/beatmaps" element={<RequireAuth><Beatmaps/></RequireAuth>}/>
          <Route path="/discover" element={<RequireAuth><Discover/></RequireAuth>}/>
          <Route path="/team" element={<RequireAuth><Team/></RequireAuth>}/>
          <Route path="/statistics" element={<RequireAuth><Statistics/></RequireAuth>}/>
          <Route path="/ranked" element={<RequireAuth><Archive key="RANKED" page="RANKED"/></RequireAuth>}/>
          <Route path="/graveyard" element={<RequireAuth><Archive key="GRAVEYARD" page="GRAVEYARD"/></RequireAuth>}/>
          <Route path="/admin" element={<RequireAuth><Admin/></RequireAuth>}/>
          <Route path="*" element={<NotFound/>}/>
        </Route>
      </Routes>
    </Suspense>
  )
}

/** Asks to log in with the same page as the home page, coming back here afterwards */
function RequireAuth({children}: {children: ReactNode}) {
  const session = useSession()
  const known = useSessionKnown()
  const unreachable = useSessionUnreachable()
  const location = useLocation()

  if (session?.user) return <>{children}</>
  if (!known) return <Loading/>
  if (unreachable) return <Unreachable/>
  return <Welcome returnTo={location.pathname + location.search}/>
}

function NotFound() {
  return (
    <>
      <PageHeader title="Page not found"/>
      <EmptyState title="There is nothing here">
        <p className="muted">The link may be old, or the page has moved.</p>
        <Link to="/" className="button button-primary">Back to home</Link>
      </EmptyState>
    </>
  )
}
