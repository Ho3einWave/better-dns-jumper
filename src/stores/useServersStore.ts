// store/useServerStore.ts
import { create } from "zustand";
import { loadServers, persistServers, resetServers } from "./tauriServersStore";
import { DEFAULT_SERVERS } from "../data/defaultServers";
import type { SERVER } from "../types";

type ServerState = {
    servers: SERVER[];
    isLoading: boolean;
    load: () => Promise<void>;
    addServer: (server: SERVER) => Promise<void>;
    updateServer: (server: SERVER) => Promise<void>;
    removeServer: (key: string) => Promise<void>;
    resetServers: () => Promise<void>;
};

export const useServerStore = create<ServerState>((set, get) => ({
    servers: [],
    isLoading: true,

    load: async () => {
        try {
            const data = await loadServers();
            set({ servers: data, isLoading: false });
        } catch (error) {
            // A failed store read must not leave isLoading stuck on true: the main
            // screen keeps its provider list and protocol tabs disabled while
            // loading, which reads as "the DNS list won't open" (#5). Fall back to
            // the built-in defaults so the app stays usable.
            console.error("Failed to load servers, using defaults:", error);
            set({ servers: DEFAULT_SERVERS, isLoading: false });
        }
    },

    addServer: async (server) => {
        const servers = [...get().servers, server];
        set({ servers });
        await persistServers(servers);
    },

    updateServer: async (server) => {
        const servers = get().servers.map((s) =>
            s.key === server.key ? server : s
        );
        set({ servers });
        await persistServers(servers);
    },

    removeServer: async (key) => {
        const servers = get().servers.filter((s) => s.key !== key);
        set({ servers });
        await persistServers(servers);
    },

    resetServers: async () => {
        await resetServers();
        set({ servers: await loadServers() });
    },
}));
