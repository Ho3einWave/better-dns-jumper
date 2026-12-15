import { Input } from "@heroui/input";
import { Button } from "@heroui/button";
import { useState } from "react";
import {
    usePredefinedIps,
    type PredefinedIp,
} from "../../stores/tauriPredefinedIpsStore";
import { isValidIP } from "../../utils/ipValidation";
import { useTranslation } from "react-i18next";

const PredefinedIps = () => {
    const { t } = useTranslation();
    const { ips, isLoading, save, isSaving } = usePredefinedIps();
    const [newLabel, setNewLabel] = useState("");
    const [newIp, setNewIp] = useState("");
    const [error, setError] = useState("");

    const handleAdd = () => {
        const label = newLabel.trim();
        const ip = newIp.trim();
        if (!label) {
            setError(t("validation.label_required"));
            return;
        }
        if (!isValidIP(ip)) {
            setError(t("validation.bootstrap_invalid"));
            return;
        }
        if (ips.some((p) => p.ip === ip)) {
            setError(t("validation.ip_exists"));
            return;
        }
        save([...ips, { label, ip }]);
        setNewLabel("");
        setNewIp("");
        setError("");
    };

    const handleRemove = (ip: string) => {
        save(ips.filter((p) => p.ip !== ip));
    };

    return (
        <div className="flex flex-col gap-2">
            <div>
                <span className="text-sm font-medium">
                    {t("other.predefined_ips")}
                </span>
                <p className="text-xs text-zinc-400">
                    {t("other.predefined_ips_desc")}
                </p>
            </div>
            <div className="flex flex-col gap-1">
                {ips.map((item: PredefinedIp) => (
                    <div
                        key={item.ip}
                        className="flex items-center justify-between bg-zinc-800/30 border-1 border-zinc-800 rounded-xl px-3 py-1.5"
                    >
                        <div className="flex items-center gap-2">
                            <span className="text-sm">{item.label}</span>
                            <span className="text-xs text-zinc-400">
                                {item.ip}
                            </span>
                        </div>
                        <Button
                            size="sm"
                            color="danger"
                            variant="light"
                            onPress={() => handleRemove(item.ip)}
                            isDisabled={isLoading || isSaving}
                        >
                            {t("other.remove")}
                        </Button>
                    </div>
                ))}
            </div>
            <div className="flex items-end gap-2">
                <Input
                    size="sm"
                    label={t("other.label")}
                    value={newLabel}
                    onValueChange={(v) => {
                        setNewLabel(v);
                        setError("");
                    }}
                    placeholder={t("placeholders.predefined_label_placeholder")}
                    className="flex-1"
                    isDisabled={isLoading || isSaving}
                />
                <Input
                    size="sm"
                    label={t("other.ip_address")}
                    value={newIp}
                    onValueChange={(v) => {
                        setNewIp(v);
                        setError("");
                    }}
                    placeholder={t("placeholders.predefined_ip_placeholder")}
                    className="flex-1"
                    isDisabled={isLoading || isSaving}
                />
                <Button
                    size="sm"
                    color="primary"
                    variant="flat"
                    onPress={handleAdd}
                    isDisabled={isLoading || isSaving}
                >
                    {t("other.add")}
                </Button>
            </div>
            {error && (
                <span className="text-xs text-danger">{error}</span>
            )}
        </div>
    );
};

export default PredefinedIps;
