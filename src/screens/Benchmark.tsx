import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { Button } from "@heroui/button";
import { Input } from "@heroui/input";
import { useTranslation } from "react-i18next";
import { useServerStore } from "../stores/useServersStore";
import { useTestServer, useSetDns } from "../hooks/useDns";
import { useBestInterface } from "../hooks/useInterfaces";
import { useBootstrapResolverKey } from "../stores/tauriSettingStore";
import { getBootstrapParams } from "../utils/bootstrap";
import type { InstalledApp } from "../types";

type BenchmarkResult = {
    server: string;
    domain: string;
    success: boolean;
    latency: number;
    jitter: number;
    samples: number;
    tcpLatency?: number;
    error: string | null;
};

const APP_PROFILES: Record<string, string[]> = {
    steam: ["steamcontent.com", "steampowered.com", "valve.net"],
    discord: ["discord.com", "discordapp.com", "discord.gg"],
    epic: ["epicgames.com", "unrealengine.com"],
    valorant: ["riotgames.com", "valorant.com"],
    netflix: ["netflix.com", "nflxvideo.net"],
    zoom: ["zoom.us", "zoomgov.com"],
    teams: ["teams.microsoft.com", "office.com"],
};

function profileFor(appName: string, custom: Record<string, string[]> = {}): string[] {
    const lower = appName.toLowerCase();
    const merged = { ...APP_PROFILES, ...custom };
    for (const key of Object.keys(merged)) {
        if (lower.includes(key)) return merged[key];
    }
    return [];
}

export default function Benchmark() {
    const { t } = useTranslation();
    const servers = useServerStore((s) => s.servers);
    const loadServers = useServerStore((s) => s.load);
    useEffect(() => {
        if (servers.length === 0) loadServers();
    }, [servers.length, loadServers]);
    const [apps, setApps] = useState<InstalledApp[]>([]);
    const [selected, setSelected] = useState<Set<string>>(new Set());
    const [domainsByApp, setDomainsByApp] = useState<Record<string, string>>({});
    const [scanning, setScanning] = useState(false);
    const [running, setRunning] = useState(false);
    const [results, setResults] = useState<BenchmarkResult[]>([]);
    const [showAllRanking, setShowAllRanking] = useState(false);
    const [capturedDomains, setCapturedDomains] = useState("");
    const [customProfiles, setCustomProfiles] = useState<Record<string, string[]>>(() => {
        try {
            return JSON.parse(localStorage.getItem("benchmark_profiles") || "{}");
        } catch {
            return {};
        }
    });
    const [newProfileKey, setNewProfileKey] = useState("");
    const [newProfileDomains, setNewProfileDomains] = useState("");
    const [measureTcp, setMeasureTcp] = useState(false);
    const [sampleCount, setSampleCount] = useState(3);
    const [applying, setApplying] = useState(false);
    const [applyMsg, setApplyMsg] = useState("");

    const testServer = useTestServer();
    const setDns = useSetDns();
    const bestIface = useBestInterface();
    const { data: bootstrapResolverKey } = useBootstrapResolverKey();

    const scan = async () => {
        setScanning(true);
        try {
            const list = await invoke<InstalledApp[]>("list_installed_apps");
            setApps(list);
            // preselect apps that have a known profile
            const pre = new Set<string>();
            const doms: Record<string, string> = {};
            for (const app of list) {
                const prof = profileFor(app.name, customProfiles);
                if (prof.length) {
                    pre.add(app.name);
                    doms[app.name] = prof.join(", ");
                }
            }
            setSelected(pre);
            setDomainsByApp(doms);
        } finally {
            setScanning(false);
        }
    };

    const toggle = (name: string) => {
        setSelected((prev) => {
            const next = new Set(prev);
            if (next.has(name)) next.delete(name);
            else next.add(name);
            return next;
        });
    };

    const run = async () => {
        setRunning(true);
        setResults([]);
        const collected: BenchmarkResult[] = [];
        for (const appName of selected) {
            const raw = (domainsByApp[appName] || "").trim() || capturedDomains;
            const domains = raw
                .split(",")
                .map((d) => d.trim())
                .filter(Boolean);
            if (domains.length === 0) continue;
            for (const server of servers) {
                const serverAddress = server.servers[0];
                if (!serverAddress) continue;
                const bootstrapParams = getBootstrapParams(
                    server,
                    servers,
                    bootstrapResolverKey ?? null
                );
                for (const domain of domains) {
                    try {
                        const latencies: number[] = [];
                        let lastError: string | null = null;
                        let successCount = 0;
                        for (let i = 0; i < Math.max(1, sampleCount); i++) {
                            try {
                                const r = await testServer.mutateAsync({
                                    server: serverAddress,
                                    domain,
                                    // The per-app domain chosen here must be the
                                    // one queried, not the settings test domain.
                                    explicit_domain: domain,
                                    ...bootstrapParams,
                                });
                                if (r.success) {
                                    latencies.push(r.latency);
                                    successCount++;
                                } else if (r.error) {
                                    lastError = r.error;
                                }
                            } catch (e) {
                                lastError = String(e);
                            }
                        }
                        const avg = latencies.length
                            ? Math.round(latencies.reduce((a, b) => a + b, 0) / latencies.length)
                            : 0;
                        const jitter = latencies.length
                            ? Math.max(...latencies) - Math.min(...latencies)
                            : 0;
                        let tcpLatency: number | undefined;
                        if (measureTcp) {
                            try {
                                tcpLatency = await invoke<number>("test_tcp_connect", {
                                    host: domain,
                                    port: 443,
                                });
                            } catch {
                                tcpLatency = undefined;
                            }
                        }
                        collected.push({
                            server: server.name,
                            domain,
                            success: successCount > 0,
                            latency: avg,
                            jitter,
                            samples: Math.max(1, sampleCount),
                            tcpLatency,
                            error: successCount > 0 ? null : lastError,
                        });
                    } catch (e) {
                        collected.push({
                            server: server.name,
                            domain,
                            success: false,
                            latency: 0,
                            jitter: 0,
                            samples: Math.max(1, sampleCount),
                            error: String(e),
                        });
                    }
                    setResults([...collected]);
                }
            }
        }
        setRunning(false);
    };

    // aggregate by server
    const aggregate: Record<string, { total: number; count: number; fails: number; jitterTotal: number }> = {};
    for (const r of results) {
        if (!aggregate[r.server]) aggregate[r.server] = { total: 0, count: 0, fails: 0, jitterTotal: 0 };
        if (r.success) {
            aggregate[r.server].total += r.latency;
            aggregate[r.server].jitterTotal += r.jitter;
            aggregate[r.server].count += 1;
        } else {
            aggregate[r.server].fails += 1;
        }
    }
    const ranking = Object.entries(aggregate)
        .map(([server, v]) => ({
            server,
            avg: v.count ? Math.round(v.total / v.count) : 0,
            jitter: v.count ? Math.round(v.jitterTotal / v.count) : 0,
            success: v.count,
            fails: v.fails,
        }))
        .sort((a, b) => {
            const aFailed = a.success === 0 && a.fails > 0;
            const bFailed = b.success === 0 && b.fails > 0;
            if (aFailed !== bFailed) return aFailed ? 1 : -1;
            if (a.avg !== b.avg) return a.avg - b.avg;
            if (a.jitter !== b.jitter) return a.jitter - b.jitter;
            return b.success - a.success;
        });
    const visibleRanking = showAllRanking ? ranking : ranking.slice(0, 10);

    return (
        <div className="absolute left-20 inner-container-size bg-zinc-900/50 rounded-2xl flex flex-col overflow-y-auto p-6 space-y-6">
            <h1 className="text-2xl font-bold">{t("benchmark.title")}</h1>
            <div className="flex gap-2">
                <Button color="primary" onPress={scan} isDisabled={scanning}>
                    {scanning ? t("benchmark.scanning") : t("benchmark.scan_apps")}
                </Button>
                <Button
                    color="success"
                    onPress={run}
                    isDisabled={running || selected.size === 0 || servers.length === 0}
                >
                    {running ? t("benchmark.running") : t("benchmark.run")}
                </Button>
            </div>

            <div className="flex flex-wrap gap-2 items-center">
                <Button
                    size="sm"
                    variant="flat"
                    color="secondary"
                    onPress={async () => {
                        try {
                            const logs = await invoke<any[]>("get_dns_logs", { limit: 500 });
                            const set = new Set<string>();
                            for (const l of logs) if (l.domain) set.add(l.domain);
                            setCapturedDomains(Array.from(set).join(", "));
                        } catch {
                            setCapturedDomains("");
                        }
                    }}
                >
                    {t("benchmark.capture_from_logs")}
                </Button>
                <label className="flex items-center gap-1 text-sm">
                    <input
                        type="checkbox"
                        checked={measureTcp}
                        onChange={(e) => setMeasureTcp(e.target.checked)}
                    />
                    {t("benchmark.measure_tcp")}
                </label>
                <label className="flex items-center gap-1 text-sm">
                    {t("benchmark.samples_label")}
                    <Input
                        type="number"
                        size="sm"
                        min={1}
                        max={10}
                        className="w-16"
                        value={String(sampleCount)}
                        onValueChange={(v) => setSampleCount(Number(v) || 1)}
                    />
                </label>
                <Button
                    size="sm"
                    variant="flat"
                    onPress={() => {
                        const key = newProfileKey.trim().toLowerCase();
                        const domains = newProfileDomains
                            .split(",")
                            .map((d) => d.trim())
                            .filter(Boolean);
                        if (!key || domains.length === 0) return;
                        const next = { ...customProfiles, [key]: domains };
                        setCustomProfiles(next);
                        localStorage.setItem("benchmark_profiles", JSON.stringify(next));
                        setNewProfileKey("");
                        setNewProfileDomains("");
                    }}
                >
                    {t("benchmark.add_profile")}
                </Button>
                <Input
                    size="sm"
                    className="w-40"
                    placeholder={t("benchmark.app_name_placeholder")}
                    value={newProfileKey}
                    onValueChange={setNewProfileKey}
                />
                <Input
                    size="sm"
                    className="w-64"
                    placeholder={t("benchmark.domains_placeholder")}
                    value={newProfileDomains}
                    onValueChange={setNewProfileDomains}
                />
            </div>

            {capturedDomains && (
                <div className="text-xs text-zinc-400">
                    {t("benchmark.captured_domains")} {capturedDomains}
                </div>
            )}

            {apps.length > 0 && (
                <div className="border rounded p-4 max-h-60 overflow-auto space-y-2">
                    {apps.map((app) => (
                        <div key={app.name} className="flex items-center gap-2">
                            <input
                                type="checkbox"
                                checked={selected.has(app.name)}
                                onChange={() => toggle(app.name)}
                            />
                            <span className="flex-1">{app.name}</span>
                            {selected.has(app.name) && (
                                <Input
                                    size="sm"
                                    className="w-64"
                                    placeholder={t("benchmark.domains_placeholder")}
                                    value={domainsByApp[app.name] || ""}
                                    onValueChange={(value) =>
                                        setDomainsByApp((prev) => ({
                                            ...prev,
                                            [app.name]: value,
                                        }))
                                    }
                                />
                            )}
                        </div>
                    ))}
                </div>
            )}

            {ranking.length > 0 && (
                <div>
                    <h2 className="text-xl font-semibold mb-2">{t("benchmark.results_ranking")}</h2>
                    <div className="max-h-72 overflow-auto border rounded">
                        <table className="w-full">
                            <thead>
                                <tr className="bg-zinc-700 text-white">
                                    <th className="p-2 text-left">{t("benchmark.col_rank")}</th>
                                    <th className="p-2 text-left">{t("benchmark.col_server")}</th>
                                    <th className="p-2 text-left">{t("benchmark.col_avg_latency")}</th>
                                    <th className="p-2 text-left">{t("benchmark.col_jitter")}</th>
                                    <th className="p-2 text-left">{t("benchmark.col_success")}</th>
                                    <th className="p-2 text-left">{t("benchmark.col_failed")}</th>
                                </tr>
                            </thead>
                            <tbody>
                                {visibleRanking.map((r, i) => (
                                    <tr key={r.server} className="border-t">
                                        <td className="p-2">{i === 0 && r.success > 0 ? "🏆" : i + 1}</td>
                                        <td className="p-2">{r.server}</td>
                                        <td className="p-2">{r.success ? r.avg : "—"}</td>
<td className="p-2">{r.success ? r.jitter : "—"}</td>
                                        <td className="p-2">{r.success}</td>
                                        <td className="p-2">{r.fails}</td>
                                    </tr>
                                ))}
                            </tbody>
                        </table>
                    </div>
                    {ranking.length > 10 && (
                        <Button
                            size="sm"
                            variant="light"
                            color="primary"
                            className="mt-2"
                            onPress={() => setShowAllRanking((v) => !v)}
                        >
                            {showAllRanking
                                ? t("benchmark.show_less")
                                : t("benchmark.show_more", {
                                      count: ranking.length - 10,
                                  })}
                        </Button>
                    )}
                    {ranking.length > 0 && (
                        <Button
                            color="success"
                            className="mt-3"
                            isDisabled={applying || !bestIface.data}
                            onPress={async () => {
                                setApplying(true);
                                setApplyMsg("");
                                try {
                                    const bestName = ranking[0].server;
                                    const srv = servers.find((s) => s.name === bestName);
                                    if (!srv || !srv.servers[0]) throw new Error("server not found");
                                    const iface = bestIface.data;
                                    if (!iface) throw new Error("no interface");
                                    await setDns.mutateAsync({
                                        interface_index: iface.interface_index,
                                        dns_servers: srv.servers,
                                        dns_type: srv.type,
                                    });
                                    setApplyMsg(
                                        t("benchmark.applied", {
                                            name: bestName,
                                            iface: iface.name,
                                        })
                                    );
                                } catch (e) {
                                    setApplyMsg(t("benchmark.error", { error: String(e) }));
                                } finally {
                                    setApplying(false);
                                }
                            }}
                        >
                            {applying ? t("benchmark.applying") : t("benchmark.apply_best")}
                        </Button>
                    )}
                    {applyMsg && <div className="mt-2 text-sm text-zinc-300">{applyMsg}</div>}
                </div>
            )}

            {results.length > 0 && (
                <div className="flex gap-2">
                    <Button
                        size="sm"
                        variant="flat"
                        onPress={() => {
                            const blob = new Blob([JSON.stringify(results, null, 2)], {
                                type: "application/json",
                            });
                            const url = URL.createObjectURL(blob);
                            const a = document.createElement("a");
                            a.href = url;
                            a.download = "benchmark-results.json";
                            a.click();
                            URL.revokeObjectURL(url);
                        }}
                    >
                        {t("benchmark.download_json")}
                    </Button>
                    <Button
                        size="sm"
                        variant="flat"
                        onPress={() => {
                            const header = "server,domain,success,latency,jitter,samples,tcpLatency,error";
                            const rows = results.map((r) =>
                                [
                                    r.server,
                                    r.domain,
                                    r.success,
                                    r.latency,
                                    r.jitter,
                                    r.samples,
                                    r.tcpLatency ?? "",
                                    (r.error || "").replace(/,/g, ";"),
                                ].join(",")
                            );
                            const blob = new Blob([[header, ...rows].join("\n")], {
                                type: "text/csv",
                            });
                            const url = URL.createObjectURL(blob);
                            const a = document.createElement("a");
                            a.href = url;
                            a.download = "benchmark-results.csv";
                            a.click();
                            URL.revokeObjectURL(url);
                        }}
                    >
                        {t("benchmark.download_csv")}
                    </Button>
                </div>
            )}

            {results.length > 0 && (
                <details className="border rounded p-4">
                    <summary className="cursor-pointer font-semibold">
                        {t("benchmark.details_title", { count: results.length })}
                    </summary>
                    <table className="w-full border mt-2 text-sm">
                        <thead>
                            <tr className="bg-zinc-700 text-white">
                                <th className="p-2 text-left">{t("benchmark.col_server")}</th>
                                <th className="p-2 text-left">{t("benchmark.col_domain")}</th>
                                <th className="p-2 text-left">{t("benchmark.col_status")}</th>
                                <th className="p-2 text-left">{t("benchmark.col_latency")}</th>
                                {measureTcp && (
                                    <th className="p-2 text-left">{t("benchmark.col_tcp")}</th>
                                )}
                            </tr>
                        </thead>
                        <tbody>
                            {results.map((r, i) => (
                                <tr key={i} className="border-t">
                                    <td className="p-2">{r.server}</td>
                                    <td className="p-2">{r.domain}</td>
                                    <td className="p-2">{r.success ? "✅" : "❌"}</td>
                                    <td className="p-2">{r.latency}</td>
                                    {measureTcp && <td className="p-2">{r.tcpLatency ?? "—"}</td>}
                                </tr>
                            ))}
                        </tbody>
                    </table>
                </details>
            )}
        </div>
    );
}