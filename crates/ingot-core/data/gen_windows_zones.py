import os
import sys
import urllib.request
import xml.etree.ElementTree as ET

CLDR_COMMIT = "a08ef0b1fb92a1347b63ebeebc4e12f26ab1cdb4"
BASE = "https://raw.githubusercontent.com/unicode-org/cldr/{}/common/{}"


def fetch(commit, path):
    with urllib.request.urlopen(BASE.format(commit, path), timeout=60) as r:
        return r.read()


def main():
    commit = sys.argv[1] if len(sys.argv) > 1 else CLDR_COMMIT
    out_dir = os.path.dirname(os.path.abspath(__file__))
    zones = ET.fromstring(fetch(commit, "supplemental/windowsZones.xml"))
    bcp47 = ET.fromstring(fetch(commit, "bcp47/timezone.xml"))

    mapping = {}
    for mz in zones.iter("mapZone"):
        other = mz.get("other")
        territory = mz.get("territory")
        for iana in mz.get("type", "").split():
            if territory == "001" and iana in mapping:
                continue
            prev = mapping.get(iana)
            if prev is not None and prev != other and territory != "001":
                raise SystemExit("conflict for {}: {} vs {}".format(iana, prev, other))
            mapping.setdefault(iana, other)

    types = list(bcp47.iter("type"))
    by_name = {}
    for t in types:
        names = (t.get("alias") or "").split()
        if t.get("iana"):
            names.append(t.get("iana"))
        by_name[t.get("name")] = names
    for t in types:
        names = by_name[t.get("name")]
        targets = {mapping[n] for n in names if n in mapping}
        if len(targets) == 1:
            target = targets.pop()
            for n in names:
                mapping.setdefault(n, target)
    for t in types:
        preferred = t.get("preferred")
        if t.get("deprecated") == "true" and preferred in by_name:
            targets = {mapping[n] for n in by_name[preferred] if n in mapping}
            if len(targets) == 1:
                target = targets.pop()
                for n in by_name[t.get("name")]:
                    mapping.setdefault(n, target)

    lines = ["{}\t{}".format(k, mapping[k]) for k in sorted(mapping)]
    with open(os.path.join(out_dir, "windows_zones.tsv"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    print("{} IANA names, {} Windows zones, CLDR {}".format(len(mapping), len(set(mapping.values())), commit))


main()
