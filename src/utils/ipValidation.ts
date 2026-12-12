/**
 * IP address validation shared by the server, DNS-rule, and predefined-IP
 * forms. The backend accepts IPv6 everywhere these values are used (plain
 * DNS servers, bootstrap IPs, rule responses) — only the forms were
 * IPv4-only, which made the IPv6 half of the app unreachable from the UI.
 */

export function isValidIPv4(ip: string): boolean {
    const ipRegex =
        /^(?:(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)\.){3}(?:25[0-5]|2[0-4][0-9]|[01]?[0-9][0-9]?)$/;
    return ipRegex.test(ip.trim());
}

export function isValidIPv6(ip: string): boolean {
    const value = ip.trim();
    if (!value.includes(":") || value.includes("%")) {
        return false;
    }

    // An embedded IPv4 tail (::ffff:1.2.3.4) counts as two groups; validate
    // it as IPv4 and substitute two dummy groups so the group counting below
    // stays uniform. A dot anywhere else fails the hex-group check.
    let normalized = value;
    if (value.includes(".")) {
        const lastColon = value.lastIndexOf(":");
        if (!isValidIPv4(value.slice(lastColon + 1))) {
            return false;
        }
        normalized = `${value.slice(0, lastColon + 1)}0:0`;
    }

    if ((normalized.match(/::/g) ?? []).length > 1) {
        return false;
    }

    const hasCompression = normalized.includes("::");
    const [left, right] = hasCompression
        ? normalized.split("::")
        : [normalized, ""];
    const groups = [
        ...(left ? left.split(":") : []),
        ...(right ? right.split(":") : []),
    ];

    if (!groups.every((group) => /^[0-9a-fA-F]{1,4}$/.test(group))) {
        return false;
    }

    // With compression at most 7 explicit groups are allowed; without it
    // exactly 8 are required.
    return hasCompression ? groups.length <= 7 : groups.length === 8;
}

export function isValidIP(ip: string): boolean {
    return isValidIPv4(ip) || isValidIPv6(ip);
}
