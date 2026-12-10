import { describe, expect, it } from "vitest";
import { networkName, sameNetworkPath, typedServer } from "./network";

describe("network locations", () => {
  it("are named after the folder and the server", () => {
    expect(networkName(String.raw`\\192.168.0.10\share`)).toBe("share (192.168.0.10)");
    expect(networkName(String.raw`\\nas\photos\2024\trip`)).toBe("trip (nas)");
    expect(networkName(String.raw`\\dav.example.com@SSL\DavWWWRoot`)).toBe("dav.example.com");
    expect(networkName(String.raw`\\nas@SSL@8443\DavWWWRoot\home`)).toBe("home (nas)");
    expect(networkName("smb://192.168.0.10/%EA%B3%B5%EC%9C%A0%20%ED%8F%B4%EB%8D%94")).toBe("공유 폴더 (192.168.0.10)");
    expect(networkName("smb://kim@nas:445/media/movies/")).toBe("movies (nas)");
    expect(networkName("smb://nas")).toBe("nas");
  });

  it("are servers when typed without a share", () => {
    expect(typedServer(String.raw` \\192.168.0.10 `)).toBe("192.168.0.10");
    expect(typedServer(String.raw`"\\nas\"`)).toBe("nas");
    expect(typedServer("SMB://nas/")).toBe("nas");
    for (const other of [String.raw`\\nas\share`, "smb://nas/share", String.raw`\\?\C:\x`, String.raw`\\.\pipe`, String.raw`\\`, "//nas", "nas", "https://nas"]) {
      expect(typedServer(other), other).toBe(null);
    }
  });

  it("are the same whatever the case or a trailing backslash", () => {
    expect(sameNetworkPath("\\\\NAS\\Share\\", String.raw`\\nas\share`)).toBe(true);
    expect(sameNetworkPath(String.raw`\\nas\share`, String.raw`\\nas\share2`)).toBe(false);
  });
});
