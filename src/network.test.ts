import { describe, expect, it } from "vitest";
import { networkName, sameNetworkPath } from "./network";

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

  it("are the same whatever the case or a trailing backslash", () => {
    expect(sameNetworkPath("\\\\NAS\\Share\\", String.raw`\\nas\share`)).toBe(true);
    expect(sameNetworkPath(String.raw`\\nas\share`, String.raw`\\nas\share2`)).toBe(false);
  });
});
