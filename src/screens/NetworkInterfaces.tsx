import { addToast } from "@heroui/toast";
import { useChangeInterfaceState, useInterfaces } from "../hooks/useInterfaces";
import { Button } from "@heroui/button";
import {
    getInterfaceIcon,
    getInterfaceType,
    InterfaceType,
} from "../utils/interface";
import { Connected } from "../components/icons/Connected";
import { Disconnect } from "../components/icons/Disconnect";
import { ScrollShadow } from "@heroui/scroll-shadow";
import InterfaceIp from "../components/InterfaceIp";
import { Input } from "@heroui/input";
import { useState } from "react";
import { useTranslation } from "react-i18next";

const NetworkInterfaces = () => {
    const { t } = useTranslation();
    const [search, setSearch] = useState("");
    const { data: interfaces, refetch: refetchInterfaces } = useInterfaces({
        // Push notifications (useNetworkChangeEvents) drive the refresh; this is only
        // a safety net for a notification that never arrives.
        refetchInterval: 30000,
    });

    const {
        mutateAsync: changeInterfaceState,
        isPending: isChangingInterfaceState,
    } = useChangeInterfaceState();

    const handleChangeInterfaceState = async (
        interfaceIdx: number,
        enable: boolean,
    ) => {
        addToast({
            title: t("other.change_interface_state"),
            color: "primary",
            promise: changeInterfaceStatePromise(interfaceIdx, enable),
        });
    };

    const changeInterfaceStatePromise = async (
        interfaceIdx: number,
        enable: boolean,
    ) => {
        await changeInterfaceState({
            interface_idx: interfaceIdx,
            enable: enable,
        });
        await refetchInterfaces();
    };

    const getTypePriority = (type: InterfaceType | undefined): number => {
        switch (type) {
            case InterfaceType.Vpn:
                return 0;
            case InterfaceType.Wifi:
                return 1;
            case InterfaceType.Ethernet:
                return 2;
            case InterfaceType.Virtual:
                return 3;
            case InterfaceType.Bluetooth:
                return 4;
            default:
                return 5;
        }
    };

    const processedInterfaces = interfaces
        ?.sort((a, b) => {
            // First sort by up status
            const enabledDiff = Number(b.is_up) - Number(a.is_up);
            if (enabledDiff !== 0) {
                return enabledDiff;
            }

            // Then sort by type priority
            const typeA = getInterfaceType(a.description ?? "", a.if_type);
            const typeB = getInterfaceType(b.description ?? "", b.if_type);
            const priorityA = getTypePriority(typeA);
            const priorityB = getTypePriority(typeB);
            return priorityA - priorityB;
        })
        .filter(
            (iface) =>
                iface.name?.toLowerCase().includes(search.toLowerCase()) ||
                iface.description
                    ?.toLowerCase()
                    .includes(search.toLowerCase()) ||
                iface.ip_addresses?.some((ip) => ip.includes(search)),
        );

    return (
        <div className="flex flex-col items-center justify-center h-full">
            <div className="absolute left-20 inner-container-size bg-zinc-900/50 rounded-2xl flex flex-col gap-2 overflow-hidden px-2 py-2">
                <div>
                    <Input
                        placeholder={t("tooltips.search_interfaces")}
                        value={search}
                        onChange={(e) => setSearch(e.target.value)}
                    />
                </div>
                <ScrollShadow className=" overflow-y-auto  flex flex-col gap-2 scrollbar-hide">
                    {processedInterfaces?.map((iface) => {
                        const isDisabled = iface.is_admin_disabled;
                        return (
                            <div
                                key={iface.interface_index}
                                className="flex justify-between bg-zinc-800 rounded-xl p-2 pl-2"
                            >
                                <div className="text-xs flex flex-col gap-1">
                                    <div className="flex items-center gap-1">
                                        <span className="text-xl">
                                            {getInterfaceIcon(
                                                iface.description ?? "",
                                                iface.if_type,
                                            )}
                                        </span>
                                        <span>{iface.name}</span>
                                        <span className="text-zinc-400">
                                            #{iface.interface_index}
                                        </span>
                                    </div>
                                    <div className="text-zinc-400">
                                        {iface.description}
                                    </div>
                                    <div className="text-zinc-400 flex gap-1">
                                        {iface.ip_addresses?.map((ip) => (
                                            <InterfaceIp ip={ip} />
                                        ))}
                                    </div>
                                </div>
                                <div>
                                    <Button
                                        size="sm"
                                        color={
                                            isDisabled ? "primary" : "danger"
                                        }
                                        onPress={() =>
                                            handleChangeInterfaceState(
                                                iface.interface_index,
                                                isDisabled,
                                            )
                                        }
                                        variant="flat"
                                        isDisabled={isChangingInterfaceState}
                                    >
                                        {isDisabled ? (
                                            <Connected className="text-lg" />
                                        ) : (
                                            <Disconnect className="text-lg" />
                                        )}
                                        {isDisabled ? t("tooltips.enable") : t("tooltips.disable")}
                                    </Button>
                                </div>
                            </div>
                        );
                    })}
                </ScrollShadow>
            </div>
        </div>
    );
};

export default NetworkInterfaces;
