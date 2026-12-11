import { describe, expect, it } from "vitest";
import { wayBetween } from "./motion";

describe("the way from one folder to another", () => {
  it("goes in to a folder inside, however deep", () => {
    expect(wayBetween("C:\\Users", "C:\\Users\\me")).toBe("in");
    expect(wayBetween("C:\\", "C:\\Users\\me\\Documents")).toBe("in");
    expect(wayBetween("/home", "/home/me")).toBe("in");
    expect(wayBetween("/", "/home")).toBe("in");
  });

  it("comes out to a folder above", () => {
    expect(wayBetween("C:\\Users\\me", "C:\\Users")).toBe("out");
    expect(wayBetween("/home/me/src", "/")).toBe("out");
  });

  it("counts every drive as inside This PC", () => {
    expect(wayBetween("", "D:\\")).toBe("in");
    expect(wayBetween("D:\\Work", "")).toBe("out");
  });

  it("goes aside to a folder that only starts with the same letters, or anywhere else", () => {
    expect(wayBetween("C:\\Users\\me", "C:\\Users\\me2")).toBe("aside");
    expect(wayBetween("/home/me", "/home/meg/x")).toBe("aside");
    expect(wayBetween("C:\\Users", "D:\\Users")).toBe("aside");
    expect(wayBetween("/home/me", "/home/me")).toBe("aside");
  });
});
