import { useQuery } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";

/**
 * What the running system can actually do. Mirrors the Rust `Capabilities` struct.
 *
 * The app behaves identically on Windows and on Linux with systemd-resolved or
 * NetworkManager. It is the remaining Linux arrangements that differ, and this is how
 * the UI finds out rather than silently doing something other than what it says.
 */
export type PlatformCapabilities = {
    os: "windows" | "linux";
    /** Human-readable name of the DNS mechanism in use, e.g. "systemd-resolved". */
    dns_backend: string;
    /** False when a DNS change applies to the whole machine instead of one interface. */
    per_interface: boolean;
    supports_ipv6_dns: boolean;
    /** Whether privileged operations are available right now without a prompt. */
    privileged: boolean;
    /** Set when the backend wants a caveat shown. */
    warning: string | null;
};

/**
 * Capabilities are fixed for the life of the process — the resolver backend is detected
 * once — with the exception of `privileged`, which flips the first time the user
 * approves the helper. A slow refetch covers that without polling for something that
 * almost never changes.
 */
export const usePlatform = () =>
    useQuery({
        queryKey: ["platform_capabilities"],
        queryFn: () => invoke<PlatformCapabilities>("get_platform_capabilities"),
        staleTime: 30_000,
        refetchInterval: 30_000,
    });
