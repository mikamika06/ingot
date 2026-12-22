import hashlib
import os
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

ADK_FWLINK = "https://go.microsoft.com/fwlink/?linkid=2289980"
WSIM_PAYLOAD = "package_WindowsSystemImageManager_x86_en_us"


def seven_zip():
    for name in ("7z", "7zz", "7za"):
        path = shutil.which(name)
        if path:
            return path
    raise SystemExit("7z (p7zip) is required")


def download(url, dest):
    with urllib.request.urlopen(url, timeout=120) as r:
        final = r.geturl()
        with open(dest, "wb") as f:
            shutil.copyfileobj(r, f)
    return final


def extract(tool, archive, dest):
    os.makedirs(dest, exist_ok=True)
    subprocess.run([tool, "x", "-y", "-o" + dest, archive], check=True, stdout=subprocess.DEVNULL)


def read7(b, i):
    value = 0
    shift = 0
    while True:
        c = b[i]
        i += 1
        value |= (c & 0x7F) << shift
        shift += 7
        if not c & 0x80:
            return value, i


def resources(b, base):
    i = base
    magic, _, skip = struct.unpack_from("<III", b, i)
    if magic != 0xBEEFCACE:
        return
    i += 12 + skip
    _, count, type_count = struct.unpack_from("<III", b, i)
    i += 12
    for _ in range(type_count):
        n, i = read7(b, i)
        i += n
    while (i - base) % 8:
        i += 1
    i += 4 * count
    positions = struct.unpack_from("<%dI" % count, b, i)
    i += 4 * count
    data_offset, = struct.unpack_from("<I", b, i)
    names = i + 4
    for p in positions:
        j = names + p
        n, j = read7(b, j)
        name = b[j:j + n].decode("utf-16-le")
        j += n
        offset, = struct.unpack_from("<I", b, j)
        k = base + data_offset + offset
        code, k = read7(b, k)
        if code == 0x20:
            length, = struct.unpack_from("<I", b, k)
            yield name, b[k + 4:k + 4 + length]


def find_schema(folder):
    found = set()
    for root, _, files in os.walk(folder):
        for name in files:
            b = open(os.path.join(root, name), "rb").read()
            if b"urn:schemas-microsoft-com:unattend" not in b and b"\xce\xca\xef\xbe" not in b:
                continue
            for m in re.finditer(re.escape(b"\xce\xca\xef\xbe"), b):
                try:
                    for res_name, value in resources(b, m.start()):
                        if res_name == "unattend" and b"<xsd:schema" in value:
                            found.add(value)
                except (struct.error, IndexError, UnicodeDecodeError):
                    continue
    if len(found) != 1:
        raise SystemExit("expected one unattend schema resource, found %d" % len(found))
    return found.pop()


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    root = os.path.abspath(os.path.join(here, "..", "..", ".."))
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(root, "test-out", "unattend-xsd", "unattend.xsd")
    tool = seven_zip()
    with tempfile.TemporaryDirectory() as work:
        boot = os.path.join(work, "adksetup.exe")
        final = download(ADK_FWLINK, boot)
        if not re.fullmatch(r"https://download\.microsoft\.com/download/[0-9a-f-]+/adk/adksetup\.exe", final):
            raise SystemExit("unexpected ADK URL " + final)
        extract(tool, boot, os.path.join(work, "boot"))
        manifest = None
        for name in os.listdir(os.path.join(work, "boot")):
            text = open(os.path.join(work, "boot", name), "rb").read()
            if b"<BurnManifest" in text[:400]:
                manifest = text.decode("utf-8-sig")
        if manifest is None:
            raise SystemExit("no Burn manifest in the ADK bootstrapper")
        payload = re.search(r'<Payload Id="' + WSIM_PAYLOAD + r'"[^>]*>', manifest)
        if payload is None:
            raise SystemExit("no Windows System Image Manager payload in the manifest")
        attrs = dict(re.findall(r'(\w+)="([^"]*)"', payload.group(0)))
        msi_url = final.rsplit("/", 1)[0] + "/" + urllib.parse.quote(attrs["FilePath"].replace("\\", "/"))
        msi = os.path.join(work, "wsim.msi")
        download(msi_url, msi)
        digest = hashlib.sha1(open(msi, "rb").read()).hexdigest()
        if digest.lower() != attrs["Hash"].lower():
            raise SystemExit("SHA-1 mismatch for " + msi_url)
        extract(tool, msi, os.path.join(work, "msi"))
        for name in os.listdir(os.path.join(work, "msi")):
            if name.lower().endswith(".cab"):
                extract(tool, os.path.join(work, "msi", name), os.path.join(work, "cab"))
        schema = find_schema(os.path.join(work, "cab"))
    os.makedirs(os.path.dirname(out), exist_ok=True)
    with open(out, "wb") as f:
        f.write(schema)
    print("ADK bootstrapper: " + final)
    print("WSIM installer: {} (SHA-1 {})".format(msi_url, digest))
    print("Schema: {} ({} bytes, SHA-256 {})".format(out, len(schema), hashlib.sha256(schema).hexdigest()))


main()
