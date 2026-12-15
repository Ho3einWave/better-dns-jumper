import { Outlet } from "react-router";
import Titlebar from "../components/Titlebar";
import Navigation from "../components/Navigation";
import Updater from "../components/Updater";
import { useNetworkChangeEvents } from "../hooks/useNetworkChangeEvents";
import PlatformNotice from "../components/PlatformNotice";

const DefaultLayout = () => {
    // Refresh network state the moment the OS reports a change, rather than on a timer.
    useNetworkChangeEvents();

    return (
        <div className="flex flex-col h-full">
            <Titlebar />
            <div className="w-full h-full pt-8 flex flex-col">
                <Outlet />
            </div>
            <PlatformNotice />
            <Navigation />
            <Updater />
        </div>
    );
};

export default DefaultLayout;
