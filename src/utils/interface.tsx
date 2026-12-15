import { Bluetooth } from "../components/icons/Bluetooth";
import { Ethernet } from "../components/icons/Ethernet";
import { Network } from "../components/icons/Network";
import { VirtualMachine } from "../components/icons/VirtualMachine";
import { VPN } from "../components/icons/VPN";
import { Wifi } from "../components/icons/Wifi";

export enum InterfaceType {
    Bluetooth = "bluetooth",
    Virtual = "virtual",
    Wifi = "wifi",
    Vpn = "vpn",
    Ethernet = "ethernet",
}

/**
 * IANA ifType values (RFC 1213), as reported by `NetworkInterface.if_type`.
 *
 * Windows supplies these natively; the Linux backend maps the kernel's `ARPHRD_*`
 * hardware types onto the same numbers, so this classification works on both.
 */
const IF_TYPE = {
    ethernet: 6,
    ppp: 23,
    loopback: 24,
    wifi: 71,
    tunnel: 131,
} as const;

/**
 * Works out what kind of interface this is, from its type code and its description.
 *
 * The type code is the reliable half but it is also coarse: a VMware or Hyper-V adapter
 * reports itself as plain Ethernet, and a Wi-Fi adapter's driver often does too. So the
 * description is checked first for the cases the type code cannot express, then the type
 * code decides, and description matching is the last resort for platforms or drivers
 * that report nothing useful.
 */
export const getInterfaceType = (
    description: string,
    ifType?: number
): InterfaceType | undefined => {
    const text = description.toLowerCase();

    // Distinctions the type code does not carry.
    if (text.includes("bluetooth")) return InterfaceType.Bluetooth;
    if (text.includes("vpn") || text.includes("tap-windows") || text.includes("wireguard")) {
        return InterfaceType.Vpn;
    }
    if (
        text.includes("virtual") ||
        text.includes("bridge") ||
        text.includes("veth") ||
        text.includes("docker")
    ) {
        return InterfaceType.Virtual;
    }

    switch (ifType) {
        case IF_TYPE.wifi:
            return InterfaceType.Wifi;
        case IF_TYPE.tunnel:
            return InterfaceType.Vpn;
        case IF_TYPE.loopback:
            return InterfaceType.Virtual;
        case IF_TYPE.ethernet:
        case IF_TYPE.ppp:
            return InterfaceType.Ethernet;
    }

    if (text.includes("wifi") || text.includes("wireless") || text.includes("wi-fi")) {
        return InterfaceType.Wifi;
    }
    if (text.includes("ethernet")) return InterfaceType.Ethernet;

    return undefined;
};

export const getInterfaceIcon = (description: string, ifType?: number) => {
    switch (getInterfaceType(description, ifType)) {
        case InterfaceType.Bluetooth:
            return <Bluetooth />;
        case InterfaceType.Virtual:
            return <VirtualMachine />;
        case InterfaceType.Wifi:
            return <Wifi />;
        case InterfaceType.Vpn:
            return <VPN />;
        case InterfaceType.Ethernet:
            return <Ethernet />;
        default:
            return <Network />;
    }
};
