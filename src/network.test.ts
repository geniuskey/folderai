import { describe, expect, it } from "vitest";
import { mergeShares, networkName, networkTree, sameNetworkPath, shareRows, smbLocation, typedServer } from "./network";

describe("network locations", () => {
  it("groups saved shares and an open server without changing the saved paths", () => {
    const host = String.raw`\\NAS`;
    const photos = host + "\\Photos";
    const privateFolder = "\\\\nas\\private$\\reports";
    const dav = "\\\\nas@SSL\\DavWWWRoot\\home";
    expect(networkTree([photos, dav, privateFolder, host], "nas")).toEqual([
      { host: "NAS", saved: host, folders: [{ name: "Photos", address: photos }, { name: "private$\\reports", address: privateFolder }] },
      dav,
    ]);
    expect(networkTree([], "storage")).toEqual([{ host: "storage", folders: [] }]);
    expect(smbLocation("smb://storage/My%20Photos/")?.names).toEqual(["My Photos"]);
    for (const path of ["\\\\?\\C:\\", "\\\\.\\pipe", "\\\\dav\\DavWWWRoot", "C:\\", "https://nas"]) {
      expect(smbLocation(path)).toBeNull();
    }
  });

  it("keeps hidden shares, avoids duplicate saved shares, and displays ordinary folders", () => {
    const saved = [{ name: "Private$", address: "\\\\nas\\Private$" }, { name: "Music", address: "\\\\nas\\Music" }];
    const photos = { name: "Photos", address: "\\\\nas\\Photos" };
    const found = [{ name: "music", address: "\\\\NAS\\music\\" }, photos];
    expect(mergeShares(saved, [])).toEqual([saved[1], saved[0]]);
    expect(mergeShares(saved, found)).toEqual([saved[1], photos, saved[0]]);
    expect(shareRows(found, true)[0]).toMatchObject({ index: 0, path: photos.address, name: "Photos", folder: true, kind: "dir" });
    expect(shareRows(found, false)[0].name).toBe("music");
  });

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
