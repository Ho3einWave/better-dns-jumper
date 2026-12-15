import { MutationOptions, useMutation, useQuery } from "@tanstack/react-query";
import { invoke } from "@tauri-apps/api/core";
import { loadTestDomain } from "../stores/tauriSettingStore";
import { DEFAULT_SETTING } from "../data/defaultSetting";

export type BootstrapResolverInfo = {
    server: string;
    bootstrap_ip?: string;
};

export const useSetDns = (
    params?: MutationOptions<
        void,
        Error,
        {
            interface_index: number;
            dns_servers: string[];
            dns_type: "doh" | "dns" | "dot" | "doq" | "doh3";
            bootstrap_ip?: string;
            bootstrap_resolver?: BootstrapResolverInfo;
        }
    >
) => {
    return useMutation({
        mutationFn: (params: {
            interface_index: number;
            dns_servers: string[];
            dns_type: "doh" | "dns" | "dot" | "doq" | "doh3";
            bootstrap_ip?: string;
            bootstrap_resolver?: BootstrapResolverInfo;
        }) => {
            return invoke<void>("set_dns", params);
        },
        ...params,
    });
};

export const useClearDns = (
    params?: MutationOptions<void, Error, { interface_index: number }>
) => {
    return useMutation({
        mutationFn: (params: { interface_index: number }) => {
            return invoke<void>("clear_dns", params);
        },

        ...params,
    });
};

export const useGetInterfaceDnsInfo = (interface_idx: number | null) => {
    return useQuery({
        queryKey: ["interface_info", interface_idx],
        queryFn: () => {
            return invoke<InterfaceDnsInfo>("get_interface_dns_info", {
                interface_idx,
            });
        },
        // Changes normally arrive by push (see useNetworkChangeEvents). This slow poll
        // only exists so a missed or unregistered notification cannot leave the UI
        // stale forever — registration is allowed to fail on the Rust side.
        refetchInterval: 30000,
        enabled: interface_idx !== null,
    });
};

export const useClearDnsCache = (
    params?: MutationOptions<void, Error, void>
) => {
    return useMutation({
        mutationFn: () => {
            return invoke<void>("clear_dns_cache");
        },
        ...params,
    });
};

export const useTestServer = (
    params?: MutationOptions<
        ServerTestResult,
        Error,
        {
            server: string;
            domain: string;
            bootstrap_ip?: string;
            bootstrap_resolver?: BootstrapResolverInfo;
            // Caller-chosen domain to actually query (e.g. per-app benchmark
            // domains). When set it wins over the configured test domain;
            // existing screens don't set it and keep the settings behavior.
            explicit_domain?: string;
        }
    >
) => {
    return useMutation({
        mutationFn: async (params: {
            server: string;
            domain: string;
            bootstrap_ip?: string;
            bootstrap_resolver?: BootstrapResolverInfo;
            explicit_domain?: string;
        }) => {
            const { explicit_domain, ...rest } = params;
            const configuredDomain = await loadTestDomain();
            return invoke<ServerTestResult>("test_server", {
                ...rest,
                domain:
                    explicit_domain ||
                    configuredDomain ||
                    DEFAULT_SETTING.test_domain,
            });
        },
        ...params,
    });
};

export type ServerTestResult = {
    success: boolean;
    latency: number;
    error: string | null;
};

export type InterfaceDnsInfo = {
    interface_index: number;
    dns_servers: string[];
    interface_name: string;
};
