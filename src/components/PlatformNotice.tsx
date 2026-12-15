import { usePlatform } from "../hooks/usePlatform";

/**
 * Shows the caveat, if any, that applies to how DNS is configured on this machine.
 *
 * On Windows and on Linux with systemd-resolved or NetworkManager there is nothing to
 * say and this renders nothing. It appears when the backend is system-wide — a
 * `resolvconf` or bare `/etc/resolv.conf` system — where picking an interface does not
 * limit the change to it, and the user is entitled to know that before relying on it.
 */
const PlatformNotice = () => {
    const { data: platform } = usePlatform();

    if (!platform?.warning) return null;

    return (
        <div className="mx-2 mb-2 rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-2 text-[11px] leading-relaxed text-amber-200">
            <div className="font-medium">
                DNS is managed system-wide on this system
                <span className="text-amber-200/60"> ({platform.dns_backend})</span>
            </div>
            <div className="text-amber-200/80">{platform.warning}</div>
        </div>
    );
};

export default PlatformNotice;
