import html.parser
import os
import re
import urllib.request

LCID_URL = "https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-lcid/a9eac961-e77d-41a6-90a5-ce1a8b0cdb9c"
INPUT_URL = "https://learn.microsoft.com/en-us/windows-hardware/manufacture/desktop/default-input-locales-for-windows-language-packs"

TAG = r"[A-Za-z]{2,3}(?:-[A-Za-z]{4})?(?:-(?:[A-Za-z]{2}|[0-9]{3}))?"
PROFILE = r"[0-9A-Fa-f]{4}:(?:[0-9A-Fa-f]{8}|\{[0-9A-Fa-f-]{36}\}\{[0-9A-Fa-f-]{36}\})"
TIE_BREAK = {
    "zh-tw": "Chinese (Traditional, Taiwan)",
    "bo-cn": "Tibetan",
}


class Tables(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.rows = []
        self.row = None
        self.cell = None

    def handle_starttag(self, tag, attrs):
        if tag == "tr":
            self.row = []
        elif tag in ("td", "th") and self.row is not None:
            self.cell = []
        elif tag == "br" and self.cell is not None:
            self.cell.append(" ")

    def handle_endtag(self, tag):
        if tag in ("td", "th") and self.row is not None and self.cell is not None:
            self.row.append(" ".join("".join(self.cell).split()))
            self.cell = None
        elif tag == "tr" and self.row is not None:
            self.rows.append(self.row)
            self.row = None

    def handle_data(self, data):
        if self.cell is not None:
            self.cell.append(data)


def rows(url):
    with urllib.request.urlopen(url, timeout=60) as r:
        p = Tables()
        p.feed(r.read().decode("utf-8"))
        return p.rows


def main():
    out_dir = os.path.dirname(os.path.abspath(__file__))

    locales = {}
    for row in rows(LCID_URL):
        if len(row) < 4:
            continue
        lcid, tag = row[2], row[3]
        if not re.fullmatch(r"0x[0-9A-Fa-f]{4,5}", lcid) or not re.fullmatch(TAG, tag):
            continue
        value = int(lcid, 16)
        if value in (0x1000, 0x0000) or value > 0xFFFF or "-" not in tag:
            continue
        if re.fullmatch(r"[A-Za-z]{2,3}-[A-Za-z]{4}", tag):
            continue
        key = tag.lower()
        if key in locales and locales[key][1] != value:
            raise SystemExit("conflicting LCID for {}".format(tag))
        locales[key] = (tag, value)

    seen = {}
    for row in rows(INPUT_URL):
        if len(row) < 2:
            continue
        m = re.match(r"^(" + TAG + r"):.*\((" + PROFILE + r")\)\s*$", row[1])
        if not m:
            continue
        tag, profile = m.group(1), m.group(2)
        lang, _, kbd = profile.partition(":")
        profile = lang.upper() + ":" + kbd.upper()
        seen.setdefault(tag.lower(), []).append((row[0], tag, profile))
    inputs = {}
    for key, entries in seen.items():
        counts = {}
        for _, _, profile in entries:
            counts[profile] = counts.get(profile, 0) + 1
        best = max(counts.values())
        winners = [p for p in counts if counts[p] == best]
        if len(winners) > 1:
            chosen = [e for e in entries if e[0] == TIE_BREAK.get(key)]
            if len(chosen) != 1 or chosen[0][2] not in winners:
                raise SystemExit("unresolved default input profile for {}: {}".format(key, entries))
            winners = [chosen[0][2]]
        inputs[key] = (entries[0][1], winners[0])

    with open(os.path.join(out_dir, "windows_locales.tsv"), "w", encoding="utf-8", newline="\n") as f:
        for key in sorted(locales):
            tag, value = locales[key]
            f.write("{}\t{:04X}\n".format(tag, value))
    with open(os.path.join(out_dir, "windows_input_defaults.tsv"), "w", encoding="utf-8", newline="\n") as f:
        for key in sorted(inputs):
            tag, profile = inputs[key]
            f.write("{}\t{}\n".format(tag, profile))
    print("{} locales with an LCID, {} default input profiles".format(len(locales), len(inputs)))


main()
