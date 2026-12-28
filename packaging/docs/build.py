# Purpose: Build docs/index.html from README.md, so that the web guide always has the same content.
# Rationale: Uses only Python's standard library, so `make docs` needs nothing to be installed.
# Constraints: Knows only the Markdown that README.md uses. A broken link, a missing picture or an outdated diagram stops the build.

import html
import re
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
OUTPUT = ROOT / "docs" / "index.html"
FIRST_SECTION = "## Why vcan-rs"


def read(path: Path) -> str:
    return path.read_text(encoding="utf-8")


def escape(text: str) -> str:
    return html.escape(text, quote=False)


def slug(heading: str) -> str:
    """The anchor that code hosts give a heading, so README links work in both places."""
    return re.sub(r"[^\w\- ]", "", heading.lower()).strip().replace(" ", "-")


def inline(text: str) -> str:
    codes: list[str] = []

    def keep(match: re.Match) -> str:
        codes.append(f"<code>{escape(match[1])}</code>")
        return f"\0{len(codes) - 1}\0"

    # Code is set aside first, because its content is not Markdown.
    text = escape(re.sub(r"`([^`]+)`", keep, text))
    text = re.sub(r"\[([^\]]+)\]\(([^)]+)\)", r'<a href="\2">\1</a>', text)
    text = re.sub(r"\*\*(.+?)\*\*", r"<strong>\1</strong>", text)
    text = re.sub(r"\*(.+?)\*", r"<em>\1</em>", text)
    return re.sub("\0(\\d+)\0", lambda match: codes[int(match[1])], text)


def image(alt: str, source: str, lazy: bool = True) -> str:
    """An image with its size, so the page does not jump while it loads."""
    path = ROOT / source
    if not path.is_file():
        sys.exit(f"make docs: README.md shows {source}, which does not exist")
    width, height = struct.unpack(">II", path.read_bytes()[16:24])
    loading = ' loading="lazy"' if lazy else ""
    address = source.removeprefix("docs/")
    return f'<img src="{address}" width="{width}" height="{height}" alt="{html.escape(alt)}"{loading}>'


def diagram(chart: list[str]) -> str:
    comment, picture = read(HERE / "diagram.html").split("-->\n", 1)
    if comment.split("\n", 1)[1].strip() != "\n".join(chart).strip():
        sys.exit("make docs: the chart in README.md has changed. Redraw packaging/docs/diagram.html")
    return picture.strip()


def table(rows: list[str]) -> str:
    def cells(row: str) -> list[str]:
        return [inline(cell.strip()) for cell in row.strip().strip("|").split("|")]

    head = cells(rows[0])
    style = ' class="compare"' if head[0] == "Without a broker" else ""
    top = "".join(f'<th scope="col">{cell}</th>' for cell in head)
    body = "".join(
        "<tr>" + "".join(f"<td>{cell}</td>" for cell in cells(row)) + "</tr>\n" for row in rows[2:]
    )
    return f'<div class="table"><table{style}><thead><tr>{top}</tr></thead><tbody>{body}</tbody></table></div>'


def items(lines: list[str], start: int, marker: str) -> tuple[list[list[str]], int]:
    """The lines of each list item without their indentation, and where the list ends."""
    found: list[list[str]] = []
    at = start
    while at < len(lines):
        line = lines[at]
        if match := re.match(marker, line):
            found.append([line[match.end() :]])
        elif line.startswith("   "):
            found[-1].append(line[3:])
        elif not line.strip() and at + 1 < len(lines) and lines[at + 1].startswith("   "):
            found[-1].append("")
        else:
            break
        at += 1
    return found, at


def blocks(lines: list[str]) -> list[str]:
    out: list[str] = []
    at = 0
    while at < len(lines):
        line = lines[at]
        end = at + 1
        if not line.strip():
            pass
        elif line.startswith("```"):
            while not lines[end].startswith("```"):
                end += 1
            content = lines[at + 1 : end]
            end += 1
            if line == "```mermaid":
                out.append(diagram(content))
            else:
                code = escape("\n".join(content))
                out.append(f'<div class="code"><pre tabindex="0"><code>{code}\n</code></pre></div>')
        elif match := re.match(r"(#+) (.+)", line):
            level = len(match[1])
            out.append(f'<h{level} id="{slug(match[2])}">{inline(match[2])}</h{level}>')
        elif match := re.fullmatch(r"!\[(.*)\]\((.*)\)", line):
            caption = f"<figcaption>{escape(match[1])}</figcaption>"
            out.append(f"<figure>{image(match[1], match[2])}{caption}</figure>")
        elif line.startswith("|"):
            while end < len(lines) and lines[end].startswith("|"):
                end += 1
            out.append(table(lines[at:end]))
        elif match := re.match(r"- |\d+\. ", line):
            tag, marker = ("ul", "- ") if match[0] == "- " else ("ol", r"\d+\. ")
            found, end = items(lines, at, marker)
            out.append(f"<{tag}>")
            for item in found:
                content = inline(item[0]) if len(item) == 1 else "\n".join(blocks(item))
                out.append(f"<li>{content}</li>")
            out.append(f"</{tag}>")
        else:
            while end < len(lines) and lines[end].strip() and not re.match(r"```|\||#|- ", lines[end]):
                end += 1
            out.append(f"<p>{inline(' '.join(lines[at:end]))}</p>")
        at = end
    return out


def introduction(text: str) -> tuple[str, str]:
    """The paragraphs above the first section, and the first picture with its note."""
    # The title and the list of contents have their own place in the template.
    lines = [line for line in text.split("\n") if line.strip() and line[0] not in "#!*"]
    first, *others = [inline(line) for line in lines]
    paragraphs = [f"<p>{first}</p>", *(f'<p class="small">{other}</p>' for other in others)]
    picture = re.search(r"!\[(.*)\]\((.*)\)\n\n\*(.*)\*", text)
    if not picture:
        sys.exit("make docs: README.md needs a picture and a note in italics above its first section")
    alt, source, note = picture.groups()
    return "\n".join(paragraphs), f"{image(alt, source, lazy=False)}<figcaption>{escape(note)}</figcaption>"


def contents(body: str) -> str:
    links = []
    for level, anchor, title in re.findall(r'<h([23]) id="(.*?)">(.*?)</h', body):
        style = ' class="sub"' if level == "3" else ""
        links.append(f'<a href="#{anchor}"{style}>{re.sub("<.*?>", "", title)}</a>')
    return "\n".join(links)


def check_anchors(page: str) -> None:
    anchors = re.findall(r' id="(.*?)"', page)
    if twice := sorted({anchor for anchor in anchors if anchors.count(anchor) > 1}):
        sys.exit(f"make docs: more than one heading has the anchor {', '.join(twice)}")
    if broken := sorted(set(re.findall(r'href="#(.*?)"', page)) - set(anchors)):
        sys.exit(f"make docs: links to missing sections: {', '.join(broken)}")


def main() -> None:
    readme = read(ROOT / "README.md")
    top, found, rest = readme.partition(FIRST_SECTION)
    if not found:
        sys.exit(f"make docs: README.md has no section {FIRST_SECTION!r}")
    version = re.search(r'^version = "(.+)"', read(ROOT / "Cargo.toml"), re.MULTILINE)
    if not version:
        sys.exit("make docs: Cargo.toml has no version")
    intro, hero = introduction(top)
    body = "\n".join(blocks((found + rest).split("\n")))
    parts = {"INTRO": intro, "HERO": hero, "TOC": contents(body), "BODY": body, "VERSION": version[1]}
    page = re.sub(r"@@(\w+)@@", lambda match: parts[match[1]], read(HERE / "template.html"))
    check_anchors(page)
    OUTPUT.write_text(page, encoding="utf-8", newline="\n")
    print(OUTPUT.relative_to(ROOT).as_posix())


if __name__ == "__main__":
    main()
