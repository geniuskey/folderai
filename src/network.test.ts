import { describe, expect, it } from "vitest";
import { networkName, sameNetworkPath } from "./network";

describe("network locations", () => {
  it("are named after the folder and the server", () => {
    expect(networkName(String.raw`\\192.168.0.10\share`)).toBe("share (192.168.0.10)");
    expect(networkName(String.raw`\\nas\photos\2024\trip`)).toBe("trip (nas)");
    expect(networkName(String.raw`\\dav.example.com@SSL\DavWWWRoot`)).toBe("dav.example.com");
    expect(networkName(String.raw`\\nas@SSL@8443\DavWWWRoot\home`)).toBe("home (nas)");
  });

  it("are the same whatever the case or a trailing backslash", () => {
    expect(sameNetworkPath("\\\\NAS\\Share\\", String.raw`\\nas\share`)).toBe(true);
    expect(sameNetworkPath(String.raw`\\nas\share`, String.raw`\\nas\share2`)).toBe(false);
  });
});
