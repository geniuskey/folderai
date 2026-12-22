import { describe, expect, it } from "vitest";
import { mathml, parse } from "./ui/markdown";
import type { Node } from "./ui/markdown";

/** The nodes in short, such as p(Move strong(all)). */
const brief = (nodes: Node[]): string =>
  nodes.map((n) => (typeof n === "string" ? n : n.tag + (n.display ? "!" : "") + "(" + brief(n.children) + ")")).join("");
const of = (text: string) => brief(parse(text));
const T = "`";

describe("what the assistant writes", () => {
  it("can have bold and code in a line, and keeps marks that are not closed", () => {
    expect(of("Move **all** of " + T + "*.jpg" + T + " *now*")).toBe("p(Move strong(all) of code(*.jpg) em(now))");
    expect(of("2 ** 3 and a " + T + " alone")).toBe("p(2 ** 3 and a " + T + " alone)");
    expect(of("<b>not HTML</b>")).toBe("p(<b>not HTML</b>)");
  });

  it("keeps names and paths as they are", () => {
    for (const text of ["__init__.py and _a_", "*.jpg,*.png", "*.jpg and *.png", "D:\\repo\\.git", "\\\\server\\share", "D:\\_old\\#1"]) {
      expect(of(text)).toBe("p(" + text + ")");
    }
    expect(of("2 \\* 3 costs \\$5")).toBe("p(2 * 3 costs $5)");
  });

  it("is split into paragraphs, lists, headings and code", () => {
    expect(of("## Result\nFirst line\nsecond line\n\n- one\n- **two**\n\n3. a\n4. b\n" + T.repeat(3) + "sh\nls -la\n  x\n" + T.repeat(3) + "\nEnd\n---"))
      .toBe("h(Result)p(First linebr()second line)ul(li(one)li(strong(two)))ol(li(a)li(b))pre(ls -la\n  x)p(End)hr()");
    expect(parse("3. a")).toMatchObject([{ tag: "ol", start: 3 }]);
    expect(of("• a\n  • b")).toBe("ul(li(aul(li(b))))");
    expect(of("so:\n" + T.repeat(3) + "\nhalf")).toBe("p(so:)pre(half)");
    expect(parse("  \n\n")).toEqual([]);
  });

  it("can have tables, right below text and while they are written", () => {
    const table = "크기:\n| 이름 | 크기 |\n|:--|--:|\n| " + T + "a.zip" + T + " | **2** GB |";
    expect(of(table)).toBe("p(크기:)table(thead(tr(th(이름)th(크기)))tbody(tr(td(code(a.zip))td(strong(2) GB))))");
    const [, found] = parse(table);
    expect(JSON.stringify(found)).toContain('"align":"right"');
    expect(of("| a | b |\n|---|---|\n| 1")).toContain("tbody(tr(td(1)td()))");
  });

  it("shows where links go, and loads no pictures", () => {
    expect(of("[here](https://example.com/x) ![cat](https://example.com/c.png)")).toBe("p(here (https://example.com/x) cat)");
  });

  it("finds formulas, but not in prices and names", () => {
    expect(of("값은 $x^2$이고 \\(y_1\\)입니다.")).toBe("p(값은 math(x^2)이고 math(y_1)입니다.)");
    expect(of("$$\na\n- b\n\n= c\n$$")).toBe("math!(a\n- b\n\n= c)");
    expect(of("so\n\\[ a_1 * b * c \\]\nthen")).toBe("p(so)math!(a_1 * b * c)p(then)");
    expect(of("a $$x$$ b")).toBe("p(a math!(x) b)");
    expect(of(T.repeat(3) + "math\nx\n" + T.repeat(3))).toBe("math!(x)");
    for (const text of ["$5 and $10", "$5-$10", "$HOME/$USER", "~$a.docx, ~$b.docx", "$$ open"]) expect(of(text)).toBe("p(" + text + ")");
    expect(of(T + "$x$" + T)).toBe("p(code($x$))");
  });

  it("turns TeX into MathML without links, pictures or tags", () => {
    expect(mathml("\\frac{1}{2}", true)).toMatch(/<math[^>]*>.*<mfrac>/s);
    expect(mathml("\\frac{1", false)).toBeNull();
    expect(mathml("\\text{<img src=x onerror=alert(1)>}", false)).not.toContain("<img");
    for (const tex of ["\\href{javascript:alert(1)}{x}", "\\includegraphics{https://example.com/a.png}"]) {
      expect(mathml(tex, false) ?? "").not.toMatch(/href|src=|<img/);
    }
  });
});
