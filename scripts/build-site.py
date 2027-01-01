import argparse
import datetime
import html
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
BASE = "https://mikamika06.github.io/ingot/"
PREFIX = "/ingot/"
REPO = "https://github.com/mikamika06/ingot"
REL = REPO + "/releases/latest/download/"
OG_IMAGE = BASE + "og.png"
OG_ALT = "Ingot, Rufus for Mac and Linux: Windows 11 and Linux boot USBs from a 3.8 MB download"
INDEXNOW_KEY = "7e953ce97fdab08c79a721693f1058dd"
DOCS_IMAGES = ["ingot-hero.gif", "windows-options.png", "persistence.png", "windows-26h2-boot.png", "windows-setup-check.png"]

SIBLINGS = {
    "kerf": ("Kerf", "https://mikamika06.github.io/kerf/", "Kerf, a lossless video cutter"),
    "terrella": ("Terrella", "https://github.com/mikamika06/terrella", "Terrella, an open alternative to Google Earth Pro"),
    "slipway": ("Slipway", "https://mikamika06.github.io/slipway/", "Slipway, a native GitHub Desktop for Linux"),
    "wherry": ("Wherry", "https://github.com/mikamika06/wherry", "Wherry, a free FileZilla alternative with S3 and WebDAV"),
    "daub": ("Daub", "https://mikamika06.github.io/daub/", "Daub, classic Paint for Mac and Linux"),
}

ICON = '<svg viewBox="0 0 100 100" aria-hidden="true"><rect x="9" y="9" width="82" height="82" rx="20" fill="#faf6f0"/><path d="M35 38h30l10 28H25z" fill="#d9480f"/><rect x="40" y="46.4" width="20" height="3.6" rx="1.8" fill="#fff"/></svg>'
APPLE = '<svg viewBox="0 0 24 24" aria-hidden="true" fill="currentColor"><path d="M16.37 12.6c-.02-2.2 1.8-3.26 1.88-3.31-1.02-1.5-2.62-1.7-3.19-1.72-1.36-.14-2.65.8-3.34.8-.69 0-1.75-.78-2.88-.76-1.48.02-2.85.86-3.61 2.19-1.54 2.67-.39 6.62 1.11 8.79.73 1.06 1.6 2.25 2.74 2.21 1.1-.04 1.52-.71 2.85-.71 1.33 0 1.7.71 2.87.69 1.18-.02 1.93-1.08 2.66-2.14.84-1.23 1.18-2.42 1.2-2.48-.03-.01-2.3-.88-2.33-3.5zM14.2 6.13c.6-.73 1.01-1.75.9-2.76-.87.03-1.92.58-2.54 1.31-.56.65-1.05 1.68-.92 2.67.97.08 1.96-.49 2.56-1.22z"/></svg>'
TUX = '<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3c-2.2 0-3.4 1.9-3.4 4.4 0 1.5.3 2.4-.6 3.9-1 1.7-2.6 3.6-2.6 6.2 0 .9.3 1.6.8 2.1M12 3c2.2 0 3.4 1.9 3.4 4.4 0 1.5-.3 2.4.6 3.9 1 1.7 2.6 3.6 2.6 6.2 0 .9-.3 1.6-.8 2.1"/><path d="M6.2 19.6c1 .9 2.4 1.4 5.8 1.4s4.8-.5 5.8-1.4"/><circle cx="10.4" cy="7.6" r=".6" fill="currentColor"/><circle cx="13.6" cy="7.6" r=".6" fill="currentColor"/></svg>'


def fail(msg):
    print("build-site: " + msg, file=sys.stderr)
    sys.exit(1)


def esc(s):
    return html.escape(s, quote=True)


def git_date(paths):
    try:
        out = subprocess.run(["git", "log", "-1", "--format=%cs", "--"] + [str(p) for p in paths], cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip()
    except Exception:
        out = ""
    return out or datetime.date.today().isoformat()


def strip_tags(s):
    return re.sub(r"\s+", " ", re.sub(r"<[^>]+>", "", s)).strip()


def parse_run(path):
    text = path.read_text()
    prep, write, verify = [], [], []
    wall = None
    stamps = {}
    for line in text.splitlines():
        m = re.match(r"^(Preparing Windows files|Writing|Verifying)\s+([\d.]+)%\s+(.+?)\s{2,}(.+)$", line)
        if m:
            row = {"pct": float(m.group(2)), "text": f"{m.group(3)} at {m.group(4)}"}
            {"Preparing Windows files": prep, "Writing": write, "Verifying": verify}[m.group(1)].append(row)
            continue
        m = re.match(r"^(\d\d):(\d\d):(\d\d) (Start|FAT32 layout|Writing \d+ extra)", line)
        if m:
            stamps[m.group(4).split()[0]] = int(m.group(1)) * 3600 + int(m.group(2)) * 60 + int(m.group(3))
        m = re.match(r"^wrote (\S+ \S+) in ([\d.]+) s", line)
        if m:
            wrote = (m.group(1), float(m.group(2)))
        m = re.match(r"^verified (\S+ \S+) in ([\d.]+) s", line)
        if m:
            verified = (m.group(1), float(m.group(2)))
        m = re.match(r"^exit 0 wall_ms (\d+)", line)
        if m:
            wall = int(m.group(1)) / 1000
    if not (prep and write and verify and wall and "Start" in stamps and "FAT32" in stamps):
        fail(f"cannot read the run log {path}")
    prep_real = stamps["FAT32"] - stamps["Start"]
    w_real = wrote[1]
    v_real = verified[1]
    flush_real = wall - prep_real - w_real - v_real
    prep_play, flush_play = 3.2, 0.6
    segs = []
    t = 0.0

    def add(kind, dur_play, real0, real1, **kw):
        nonlocal t
        seg = {"kind": kind, "start": round(t, 3), "end": round(t + dur_play, 3), "real0": round(real0, 3), "real1": round(real1, 3)}
        seg.update(kw)
        segs.append(seg)
        t += dur_play

    add("ready", 0.25, 0, 0, sub="Win11_26H2_English_x64.iso to a 16 GB drive image", cool0=0, cool1=0)
    add("busy", 0.3, 0, 0, label="Checking the drive…", sub="Win11_26H2_English_x64.iso to a 16 GB drive image", cool0=0, cool1=0)
    add("pct", prep_play, 0, prep_real, label="Preparing Windows files", p0=0, p1=100, sub="Splitting the 8.2 GB install.wim into parts under 4 GiB and checking them", cool0=0, cool1=0.04)
    add("pct", w_real, prep_real, prep_real + w_real, label="Writing", p0=0, p1=100, samples=write, sub="Win11_26H2_English_x64.iso to a 16 GB drive image", cool0=0.04, cool1=0.8)
    add("busy", flush_play, prep_real + w_real, prep_real + w_real + flush_real, label="Flushing to the drive…", sub="Writing 1 extra region after the main data, then flushing", cool0=0.8, cool1=0.88)
    add("verify", v_real, prep_real + w_real + flush_real, wall, label="Verifying", p0=0, p1=100, samples=verify, sub="Reading every byte back", cool0=0.88, cool1=1.0)
    add("done", 0.0, wall, wall, sub=f"wrote {wrote[0]} in {wrote[1]:.2f} s, verified in {verified[1]:.2f} s: every byte matches", cool0=1.0, cool1=1.0)
    return {"segments": segs, "wall": wall}


class Page:
    def __init__(self, d):
        self.__dict__.update(d)
        self.url = BASE + (self.slug + "/" if self.slug else "")
        self.path = PREFIX + (self.slug + "/" if self.slug else "")


def downloads():
    return (
        '<div class="dl">'
        f'<a class="btn primary" href="{REL}ingot-macos-arm64.zip">{APPLE}Download for Mac</a>'
        f'<a class="btn ghost" href="{REL}ingot-linux-x86_64.AppImage">{TUX}Download for Linux</a>'
        "</div>"
        f'<p class="dl-note">Mac: a 3.8 MB zip for Apple silicon, or the <a href="{REL}ingot-macos-x86_64.zip">build for Intel Macs</a>. '
        f'Linux: a 6.6 MB AppImage for x86_64. Free, MIT or Apache-2.0. <a href="{PREFIX}#not-yet">Not yet tested on real sticks</a>.</p>'
    )


def stage(mode, pose=None):
    data = f" data-pose='{json.dumps(pose)}'" if pose else ""
    if mode == "forge":
        imgs = (
            f'<img class="hot" src="{PREFIX}img/ingot-molten-1200.webp" srcset="{PREFIX}img/ingot-molten-720.webp 720w, {PREFIX}img/ingot-molten-1200.webp 1200w" sizes="(max-width: 960px) 100vw, 58vw" width="1200" height="1000" fetchpriority="high" decoding="async" alt="A silver ingot shaped like a USB stick, still glowing orange, resting on dark slate">'
            f'<img class="cool" src="{PREFIX}img/ingot-silver-1200.webp" srcset="{PREFIX}img/ingot-silver-720.webp 720w, {PREFIX}img/ingot-silver-1200.webp 1200w" sizes="(max-width: 960px) 100vw, 58vw" width="1200" height="1000" decoding="async" alt="" aria-hidden="true">'
        )
    else:
        imgs = f'<img src="{PREFIX}img/ingot-silver-1200.webp" srcset="{PREFIX}img/ingot-silver-720.webp 720w, {PREFIX}img/ingot-silver-1200.webp 1200w" sizes="(max-width: 960px) 100vw, 58vw" width="1200" height="1000" fetchpriority="high" decoding="async" alt="A cooled silver ingot shaped like a USB stick on dark slate">'
    return f'<div class="stage" data-mode="{mode}"{data}>{imgs}<canvas aria-label="The ingot in 3D. Drag to turn it." role="img"></canvas></div>'


def replay(run, caption):
    return (
        '<figure class="replay">'
        '<div class="bar" data-l="READY" role="img" aria-label="Ingot\'s status bar replaying one Windows 11 run, from Preparing Windows files to Done, every byte verified"><div class="fill"></div><span class="lbl">READY</span></div>'
        '<div class="replay-foot"><span class="sub">Win11_26H2_English_x64.iso to a 16 GB drive image</span><span class="clock">00:00:00</span></div>'
        f"<figcaption>{caption} <button type=\"button\">Replay</button></figcaption>"
        "</figure>"
        f'<script type="application/json" id="run">{json.dumps(run, separators=(",", ":"))}</script>'
    )


def crumbs(page):
    return f'<p class="crumbs"><a href="{PREFIX}">Ingot</a> / <span>{esc(page.crumb)}</span></p>'


def faq_html(page):
    items = "".join(f'<details><summary>{esc(f["q"])}</summary><div class="ans"><p>{f["a"]}</p></div></details>' for f in page.faq)
    return f'<section class="sec" id="questions"><div class="wrap"><h2>Questions</h2><div class="faq">{items}</div></div></section>'


def jsonld(page, pages):
    out = []
    if not page.slug:
        out.append(page.software)
    else:
        out.append({
            "@context": "https://schema.org",
            "@type": "BreadcrumbList",
            "itemListElement": [
                {"@type": "ListItem", "position": 1, "name": "Ingot", "item": BASE},
                {"@type": "ListItem", "position": 2, "name": page.crumb, "item": page.url},
            ],
        })
    if getattr(page, "faq", None):
        out.append({
            "@context": "https://schema.org",
            "@type": "FAQPage",
            "mainEntity": [{"@type": "Question", "name": f["q"], "acceptedAnswer": {"@type": "Answer", "text": strip_tags(f["a"])}} for f in page.faq],
        })
    return "".join(f'<script type="application/ld+json">{json.dumps(o, ensure_ascii=False, separators=(",", ":"))}</script>' for o in out)


def nav(page):
    items = [("rufus-for-mac", "Rufus for Mac", ""), ("rufus-for-linux", "Rufus for Linux", ""), ("vs-etcher", "vs Etcher", " opt")]
    cur = ' aria-current="page"'
    links = "".join(f'<a class="{cls.strip()}" href="{PREFIX}{s}/"{cur if page.slug == s else ""}>{t}</a>' for s, t, cls in items)
    return (
        '<header class="top"><div class="wrap">'
        f'<a class="brand" href="{PREFIX}">{ICON}<span>Ingot</span></a>'
        f'<nav class="nav" aria-label="Main">{links}<a href="{PREFIX}#install">Install</a><a class="opt" href="{REPO}">GitHub</a></nav>'
        "</div></header>"
    )


def footer(page, pages):
    guides = "".join(f'<li><a href="{p.path}">{esc(p.link)}</a></li>' for p in pages if p.slug)
    sib = "".join(f'<li><a href="{SIBLINGS[k][1]}">{esc(SIBLINGS[k][2])}</a></li>' for k in getattr(page, "siblings", []))
    sib_block = f'<h2 class="sib">More native apps for Linux and Mac</h2><ul>{sib}</ul>' if sib else ""
    return (
        '<footer class="foot"><div class="wrap">'
        f'<div><a class="brand" href="{PREFIX}">{ICON}<span>Ingot</span></a>'
        '<p class="small">Ingot is an independent project, not affiliated with Rufus or its author.</p>'
        '<p class="small">Version 0.1.0. MIT or Apache-2.0. No telemetry, ads or update checks.</p></div>'
        f'<div><h2>Guides</h2><ul>{guides}</ul></div>'
        f'<div><h2>Project</h2><ul><li><a href="{REPO}">Ingot on GitHub</a></li><li><a href="{REPO}/releases/latest">Releases</a></li><li><a href="{REPO}/blob/main/DESIGN.md">DESIGN.md</a></li><li><a href="{PREFIX}#not-yet">Not yet</a></li></ul>{sib_block}</div>'
        "</div></footer>"
    )


def window_srcset(m):
    base, dk = m.group(1), m.group(2) or ""
    sizes = "(max-width: 960px) min(250px, 56vw), 470px" if dk else "(max-width: 960px) 90vw, 560px"
    return f'<img src="{base}.webp" srcset="{base}-560.webp 560w, {base}.webp 1120w" sizes="{sizes}"{dk}'


def render(page, pages, css, run, body):
    subs = {
        "{{base}}": PREFIX,
        "{{rel}}": REL,
        "{{repo}}": REPO,
        "{{downloads}}": downloads(),
        "{{crumbs}}": crumbs(page) if page.slug else "",
        "{{faq}}": faq_html(page) if getattr(page, "faq", None) else "",
        "{{lead}}": getattr(page, "lead", ""),
    }
    for k, v in subs.items():
        body = body.replace(k, v)
    body = re.sub(r"\{\{stage:(\w+)\}\}", lambda m: stage(m.group(1)), body)
    body = re.sub(r"\{\{replay:([^}]+)\}\}", lambda m: replay(run, m.group(1)), body)
    body = re.sub(r'<img src="([^"]*img/ingot-window-[a-z0-9-]+)\.webp"( data-k="[a-z]+")?', window_srcset, body)
    left = re.findall(r"\{\{[^}]*\}\}", body)
    if left:
        fail(f"{page.src}: unknown placeholders {left}")
    preload = ""
    if "ingot-molten-1200.webp" in body:
        preload = f'<link rel="preload" as="image" href="{PREFIX}img/ingot-molten-1200.webp" imagesrcset="{PREFIX}img/ingot-molten-720.webp 720w, {PREFIX}img/ingot-molten-1200.webp 1200w" imagesizes="(max-width: 960px) 100vw, 58vw" fetchpriority="high">'
    elif "ingot-silver-1200.webp" in body:
        preload = f'<link rel="preload" as="image" href="{PREFIX}img/ingot-silver-1200.webp" imagesrcset="{PREFIX}img/ingot-silver-720.webp 720w, {PREFIX}img/ingot-silver-1200.webp 1200w" imagesizes="(max-width: 960px) 100vw, 58vw" fetchpriority="high">'
    head = f"""<!doctype html>
<html lang="en" data-base="{PREFIX}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{esc(page.title)}</title>
<meta name="description" content="{esc(page.description)}">
<link rel="canonical" href="{page.url}">
<meta name="theme-color" content="#171716">
<meta name="color-scheme" content="dark">
<link rel="icon" href="{PREFIX}favicon.svg" type="image/svg+xml">
<link rel="icon" href="{PREFIX}favicon-48.png" sizes="48x48" type="image/png">
<link rel="apple-touch-icon" href="{PREFIX}apple-touch-icon.png">
<meta property="og:type" content="website">
<meta property="og:site_name" content="Ingot">
<meta property="og:title" content="{esc(page.og_title)}">
<meta property="og:description" content="{esc(page.og_description)}">
<meta property="og:url" content="{page.url}">
<meta property="og:image" content="{OG_IMAGE}">
<meta property="og:image:width" content="1280">
<meta property="og:image:height" content="640">
<meta property="og:image:alt" content="{esc(OG_ALT)}">
<meta name="twitter:card" content="summary_large_image">
<meta name="twitter:title" content="{esc(page.og_title)}">
<meta name="twitter:description" content="{esc(page.og_description)}">
<meta name="twitter:image" content="{OG_IMAGE}">
<meta name="twitter:image:alt" content="{esc(OG_ALT)}">
{preload}
<style>{css}</style>
{jsonld(page, pages)}
<script src="{PREFIX}site.js" defer></script>
<script data-goatcounter="https://mikamika06.goatcounter.com/count" async src="https://gc.zgo.at/count.js"></script>
</head>
<body>
<a class="skip" href="#main">Skip to content</a>
{nav(page)}
<main id="main">
{body}
</main>
{footer(page, pages)}
</body>
</html>
"""
    return head


def not_found(css):
    return f"""<!doctype html>
<html lang="en" data-base="{PREFIX}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Page not found: Ingot</title>
<meta name="description" content="This page does not exist on the Ingot site. Ingot is Rufus for Mac and Linux, a native bootable USB maker.">
<meta name="robots" content="noindex">
<link rel="icon" href="{PREFIX}favicon.svg" type="image/svg+xml">
<style>{css}</style>
<script data-goatcounter="https://mikamika06.goatcounter.com/count" async src="https://gc.zgo.at/count.js"></script>
</head>
<body>
<header class="top"><div class="wrap"><a class="brand" href="{PREFIX}">{ICON}<span>Ingot</span></a><nav class="nav" aria-label="Main"><a href="{PREFIX}#install">Install</a><a href="{REPO}">GitHub</a></nav></div></header>
<main id="main"><section class="hero page-hero"><div class="wrap"><div class="hero-copy">
<h1>This page is not here</h1>
<p class="lead">The address may have changed. Ingot is Rufus for Mac and Linux: it writes Windows and Linux ISOs to USB sticks and reads every byte back.</p>
<div class="dl"><a class="btn primary" href="{PREFIX}">Go to the Ingot home page</a><a class="btn ghost" href="{PREFIX}#install">Install Ingot</a></div>
<p class="dl-note">The code and the releases are on <a href="{REPO}">GitHub</a>.</p>
</div></div></section></main>
</body>
</html>
"""


def llms(pages):
    home = pages[0]
    lines = [
        "# Ingot",
        "",
        "> " + strip_tags(home.lead),
        "",
        "## Docs",
        "",
    ]
    for p in pages:
        lines.append(f"- [{p.link}]({p.url}): {p.description}")
    lines += [
        f"- [README]({REPO}#readme): what Ingot does, proof, numbers and safety",
        f"- [DESIGN.md]({REPO}/blob/main/DESIGN.md): how it works and how every number was measured",
        "",
        "## Install",
        "",
        f"- macOS, Apple silicon: {REL}ingot-macos-arm64.zip",
        f"- macOS, Intel: {REL}ingot-macos-x86_64.zip",
        "- After a browser download, once: `xattr -d com.apple.quarantine Ingot.app` (signed ad hoc, not notarized)",
        f"- Linux x86_64: {REL}ingot-linux-x86_64.AppImage, then `chmod +x ingot-linux-x86_64.AppImage && ./ingot-linux-x86_64.AppImage`",
        "- From source: `cargo build --release -p ingot-app` (Rust 1.100; Windows mode also needs wimlib)",
        "",
        "## Optional",
        "",
        f"- [Repository]({REPO})",
        f"- [Releases]({REPO}/releases)",
        "",
    ]
    return "\n".join(lines)


def check_assets(out):
    missing = []
    for f in out.rglob("*.html"):
        text = f.read_text()
        refs = re.findall(r'(?:src|href|poster)="([^"]+)"', text)
        for s in re.findall(r'(?:srcset|imagesrcset)="([^"]+)"', text):
            refs += [part.strip().split(" ")[0] for part in s.split(",")]
        refs += re.findall(r"url\(([^)]+)\)", text)
        for r in refs:
            r = r.strip("'\"")
            if r.startswith(BASE):
                r = PREFIX + r[len(BASE):]
            if not r.startswith(PREFIX):
                continue
            path = r.split("#")[0].split("?")[0][len(PREFIX):]
            target = out / path
            if path == "" or path.endswith("/"):
                target = target / "index.html"
            if not target.exists():
                missing.append(f"{f.relative_to(out)} -> {r}")
    return missing


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="_site")
    a = ap.parse_args()
    out = (ROOT / a.out).resolve() if not Path(a.out).is_absolute() else Path(a.out)
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)

    data = json.loads((SITE / "pages.json").read_text())
    pages = [Page(p) for p in data["pages"]]
    run = parse_run(SITE / "data" / "win11-26h2-gpt.log")
    css = (SITE / "static" / "site.css").read_text()
    css = re.sub(r"\s*\n\s*", "", css)

    static = SITE / "static"
    for f in static.rglob("*"):
        if f.is_file() and f.name != "site.css":
            dst = out / f.relative_to(static)
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(f, dst)
    (out / "img").mkdir(exist_ok=True)
    for name in DOCS_IMAGES:
        src = ROOT / "docs" / name
        if not src.exists():
            fail(f"missing docs/{name}")
        shutil.copy2(src, out / "img" / name)

    sitemap = []
    for p in pages:
        src = SITE / "pages" / p.src
        if not src.exists():
            fail(f"missing page source {src}")
        body = src.read_text()
        doc = render(p, pages, css, run, body)
        h1 = re.findall(r"<h1[ >]", doc)
        if len(h1) != 1:
            fail(f"{p.src}: {len(h1)} h1 elements")
        if len(p.title) > 60:
            fail(f"{p.src}: title is {len(p.title)} characters")
        if not 120 <= len(p.description) <= 160:
            fail(f"{p.src}: description is {len(p.description)} characters")
        dst = out / (p.slug + "/index.html" if p.slug else "index.html")
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(doc)
        if len(doc.encode()) > 60000:
            print(f"build-site: warning: {dst.relative_to(out)} is {len(doc.encode())} bytes", file=sys.stderr)
        sitemap.append((p.url, git_date([src, SITE / "pages.json", SITE / "static"])))

    (out / "404.html").write_text(not_found(css))
    sm = ['<?xml version="1.0" encoding="UTF-8"?>', '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">']
    for url, date in sitemap:
        sm.append(f"<url><loc>{url}</loc><lastmod>{date}</lastmod></url>")
    sm.append("</urlset>")
    (out / "sitemap.xml").write_text("\n".join(sm) + "\n")
    (out / "llms.txt").write_text(llms(pages))
    (out / ".nojekyll").write_text("")

    missing = check_assets(out)
    if missing:
        fail("missing assets:\n  " + "\n  ".join(missing))
    print(f"build-site: {len(pages)} pages in {out}")


if __name__ == "__main__":
    main()
