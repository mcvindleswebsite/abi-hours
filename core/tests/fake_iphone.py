"""Plays an iPhone at 10.7.0.1, to try the whole way in without one: remote pairing, the encrypted
tunnel, the list of services, the file service, the heartbeat and the restart.

Needs Linux, root (for the network interface it makes), Python 3.13 and `cryptography`.

    fake_iphone.py MEDIA_FOLDER PAIRING_FILE [PORT]

MEDIA_FOLDER is its /var/mobile/Media. PAIRING_FILE is made if it isn't there. With STRICT=1 in the
environment it refuses to put a file in the place of another.
"""

import base64
import fcntl
import json
import os
import plistlib
import select
import socket
import ssl
import struct
import sys
import threading
import time
import uuid

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey, X25519PublicKey
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305
from cryptography.hazmat.primitives.kdf.hkdf import HKDF

ROOT, PAIRING = sys.argv[1:3]
PORT = int(sys.argv[3]) if len(sys.argv) > 3 else 49152
PHONE, INSIDE, COMPUTER = "10.7.0.1", "10.99.0.1", "10.99.0.2"


def say(*words):
    print(*words, flush=True)


def read(stream, size):
    data = b""
    while len(data) < size:
        part = stream.recv(size - len(data))
        if not part:
            raise EOFError
        data += part
    return data


# ---- the network


def request(name, payload):
    return name.encode().ljust(16, b"\0") + payload.ljust(24, b"\0")


def bring_up(name, address, mask):
    def with_address(ip):
        return request(name, struct.pack("H2s4s", socket.AF_INET, b"\0\0", socket.inet_aton(ip)))

    fcntl.ioctl(control, 0x8916, with_address(address))  # SIOCSIFADDR
    fcntl.ioctl(control, 0x891C, with_address(mask))  # SIOCSIFNETMASK
    fcntl.ioctl(control, 0x8914, request(name, struct.pack("h", 0x41)))  # SIOCSIFFLAGS: up, running


control = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
bring_up("lo:7", PHONE, "255.255.255.255")
tun = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
fcntl.ioctl(tun, 0x400454CA, request("phone0", struct.pack("H", 0x1001)))  # TUNSETIFF: packets only
fcntl.ioctl(control, 0x8922, request("phone0", struct.pack("i", 1400)))  # SIOCSIFMTU
bring_up("phone0", INSIDE, "255.255.255.0")


def serve(address, handler, port=0):
    listener = socket.create_server((address, port))

    def talk(stream):
        try:
            handler(stream)
        except (EOFError, OSError):
            pass
        except Exception as e:  # noqa: BLE001
            say("!!", handler.__name__, repr(e))
        finally:
            stream.close()

    def accept():
        while True:
            threading.Thread(target=talk, args=(listener.accept()[0],), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()
    return listener.getsockname()[1]


# ---- the services


def send_plist(stream, value):
    body = plistlib.dumps(value)
    stream.sendall(struct.pack(">I", len(body)) + body)


def read_plist(stream):
    return plistlib.loads(read(stream, struct.unpack(">I", read(stream, 4))[0]))


def check_in(stream):
    assert read_plist(stream)["Request"] == "RSDCheckin"
    send_plist(stream, {"Request": "RSDCheckin"})
    send_plist(stream, {"Request": "StartService"})


def files(stream):
    check_in(stream)
    opened = {}
    magic = 0x4141504C36414643

    def place(raw):
        path = raw.rstrip(b"\0").decode()
        assert path.startswith("/"), path
        return ROOT + path

    def answer(op, header=b"", data=b""):
        size = 40 + len(header)
        stream.sendall(struct.pack("<5Q", magic, size + len(data), size, number, op) + header + data)

    def status(code=0):
        answer(1, struct.pack("<Q", code))

    while True:
        its_magic, entire, head, number, op = struct.unpack("<5Q", read(stream, 40))
        assert its_magic == magic
        header, data = read(stream, head - 40), read(stream, entire - head)
        first = struct.unpack("<Q", header[:8])[0] if len(header) >= 8 else 0
        try:
            match op:
                case 0x08:
                    path = place(header)
                    (os.rmdir if os.path.isdir(path) else os.remove)(path)
                    say("remove", header.decode())
                    status()
                case 0x09:
                    os.mkdir(place(header))
                    status()
                case 0x0A:
                    info = os.stat(place(header))
                    kind = "S_IFDIR" if os.path.isdir(place(header)) else "S_IFREG"
                    facts = {"st_size": info.st_size, "st_blocks": info.st_blocks, "st_nlink": 1, "st_ifmt": kind,
                             "st_mtime": info.st_mtime_ns, "st_birthtime": info.st_mtime_ns}
                    answer(2, data="".join(f"{k}\0{v}\0" for k, v in facts.items()).encode())
                case 0x0B:
                    answer(2, data=b"Model\0iPhone18,1\0FSTotalBytes\x00256000000000\0FSFreeBytes\x0090000000000\0FSBlockSize\x004096\0")
                case 0x0D:
                    mode = {1: "rb", 3: "wb"}[first]
                    opened[number] = open(place(header[8:]), mode, buffering=0)
                    if first == 3:
                        say("create", header[8:].decode())
                    answer(0x0E, struct.pack("<Q", number))
                case 0x0F:
                    answer(2, data=opened[first].read(struct.unpack("<Q", header[8:])[0]))
                case 0x10:
                    opened[first].write(data)
                    status()
                case 0x14:
                    opened.pop(first).close()
                    status()
                case 0x18:
                    old, new = header.rstrip(b"\0").split(b"\0")
                    if os.path.exists(place(new)) and os.environ.get("STRICT"):
                        say("refused to replace", new.decode())
                        status(16)
                        continue
                    os.rename(place(old), place(new))
                    say("rename", old.decode(), "->", new.decode())
                    status()
                case _:
                    raise AssertionError(f"operation {op:#x}")
        except FileNotFoundError:
            status(8)


def heartbeat(stream):
    check_in(stream)
    while True:
        send_plist(stream, {"Command": "Marco", "Interval": 10})
        assert read_plist(stream)["Command"] == "Polo"
        time.sleep(1)


def diagnostics(stream):
    check_in(stream)
    say("asked to", read_plist(stream)["Request"])
    send_plist(stream, {"Status": "Success"})


def xpc(value):
    def padded(data):
        return data + b"\0" * (-len(data) % 4)

    match value:
        case bool():
            return struct.pack("<II", 0x2000, value)
        case int():
            return struct.pack("<IQ", 0x4000, value)
        case uuid.UUID():
            return struct.pack("<I", 0xA000) + value.bytes
        case str():
            data = value.encode() + b"\0"
            return struct.pack("<II", 0x9000, len(data)) + padded(data)
        case dict():
            data = struct.pack("<I", len(value))
            data += b"".join(padded(k.encode() + b"\0") + xpc(v) for k, v in value.items())
            return struct.pack("<II", 0xF000, len(data)) + data


def service_list(stream):
    def frame(kind, flags, channel, payload):
        return struct.pack(">I", len(payload))[1:] + bytes([kind, flags]) + struct.pack(">I", channel) + payload

    services = {
        name: {"Entitlement": "com.apple.mobile.lockdown.remote.trusted", "Port": str(port), "Properties": {"UsesRemoteXPC": False}}
        for name, port in SERVICES.items()
    }
    body = struct.pack("<II", 0x42133742, 5) + xpc({
        "MessageType": "Handshake", "MessagingProtocolVersion": 7, "UUID": uuid.uuid4(),
        "Properties": {"ProductType": "iPhone18,1", "OSVersion": "27.2"}, "Services": services,
    })
    message = struct.pack("<IIQQ", 0x29B00B92, 0x101, len(body), 1) + body
    assert read(stream, 24).startswith(b"PRI * HTTP/2.0")
    stream.sendall(frame(4, 0, 0, struct.pack(">HI", 3, 100)) + frame(4, 1, 0, b""))
    for at in range(0, len(message), 8000):
        stream.sendall(frame(0, 0, 1, message[at:at + 8000]))
    while stream.recv(4096):
        pass


SERVICES = {
    "com.apple.afc.shim.remote": serve(INSIDE, files),
    "com.apple.mobile.heartbeat.shim.remote": serve(INSIDE, heartbeat),
    "com.apple.mobile.diagnostics_relay.shim.remote": serve(INSIDE, diagnostics),
}
SERVICE_LIST = serve(INSIDE, service_list)


# ---- the tunnel


def tunnel(key):
    """Opens a port for one, and returns it."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.maximum_version = ssl.TLSVersion.TLSv1_2
    context.set_ciphers("PSK-AES256-CBC-SHA384:@SECLEVEL=0")
    context.set_psk_server_callback(lambda identity: key)

    def carry(raw):
        stream = context.wrap_socket(raw, server_side=True)
        assert stream.recv(65536).startswith(b"CDTunnel")
        body = json.dumps({
            "type": "serverHandshakeResponse", "serverAddress": INSIDE, "serverRSDPort": SERVICE_LIST,
            "clientParameters": {"address": COMPUTER, "mtu": 1400, "netmask": "255.255.255.0"},
        }).encode()
        stream.sendall(b"CDTunnel" + struct.pack(">H", len(body)) + body)
        stream.setblocking(False)
        later = (ssl.SSLWantReadError, ssl.SSLWantWriteError, BlockingIOError)
        coming, going = b"", b""
        while True:
            if not stream.pending():
                select.select([stream, tun], [stream] if going else [], [], 1)
            try:
                while part := stream.recv(65536):
                    coming += part
                return
            except later:
                pass
            while len(coming) >= 20 and len(coming) >= (size := struct.unpack(">H", coming[2:4])[0]):
                os.write(tun, coming[:size])
                coming = coming[size:]
            try:
                while len(going) < 1 << 20:
                    packet = os.read(tun, 65536)
                    going += packet if packet[0] >> 4 == 4 else b""
            except later:
                pass
            try:
                while going:
                    going = going[stream.send(going[:16000]):]
            except later:
                pass

    return serve(PHONE, carry)


# ---- remote pairing


def tlv(*entries):
    return b"".join(bytes([kind, len(value)]) + value for kind, value in entries)


def read_tlv(data):
    found = {}
    while data:
        kind, size = data[0], data[1]
        found[kind] = found.get(kind, b"") + data[2:2 + size]
        data = data[2 + size:]
    return found


def cipher(key, salt, info):
    return ChaCha20Poly1305(HKDF(hashes.SHA512(), 32, salt, info).derive(key))


def pairing(stream):
    with open(PAIRING, "rb") as file:
        computer = plistlib.load(file)
    sent = 0

    def send(message):
        nonlocal sent
        body = json.dumps({"message": message, "originatedBy": "device", "sequenceNumber": sent}).encode()
        sent += 1
        stream.sendall(b"RPPairing" + struct.pack(">H", len(body)) + body)

    def receive():
        assert read(stream, 9) == b"RPPairing"
        return json.loads(read(stream, struct.unpack(">H", read(stream, 2))[0]))["message"]

    def receive_data():
        return read_tlv(base64.b64decode(receive()["plain"]["_0"]["event"]["_0"]["pairingData"]["_0"]["data"]))

    def send_data(*entries):
        data = {"data": base64.b64encode(tlv(*entries)).decode(), "kind": "verifyManualPairing", "startNewSession": False}
        send({"plain": {"_0": {"event": {"_0": {"pairingData": {"_0": data}}}}}})

    assert receive()["plain"]["_0"]["request"]["_0"]["handshake"]["_0"]["hostOptions"]["attemptPairVerify"]
    send({"plain": {"_0": {"response": {"forRequestIdentifier": 0, "_1": {"handshake": {"_0": {"wireProtocolVersion": 26}}}}}}})

    theirs = receive_data()[3]
    ours = X25519PrivateKey.generate()
    public = ours.public_key().public_bytes_raw()
    shared = ours.exchange(X25519PublicKey.from_public_bytes(theirs))
    send_data((6, b"\x02"), (3, public), (5, bytes(100)))
    box = cipher(shared, b"Pair-Verify-Encrypt-Salt", b"Pair-Verify-Encrypt-Info")
    proof = read_tlv(box.decrypt(b"\0\0\0\0PV-Msg03", receive_data()[5], b""))
    try:
        assert proof[1].decode() == computer["identifier"]
        Ed25519PublicKey.from_public_bytes(computer["public_key"]).verify(proof[10], theirs + proof[1] + public)
    except (InvalidSignature, AssertionError):
        say("not a computer it knows")
        send_data((6, b"\x04"), (7, b"\x02"))
        receive()
        return
    send_data((6, b"\x04"))

    count = 0
    while True:
        nonce = struct.pack("<Q", count) + bytes(4)
        sealed = base64.b64decode(receive()["streamEncrypted"]["_0"])
        request = json.loads(cipher(shared, None, b"ClientEncrypt-main").decrypt(nonce, sealed, b""))
        assert base64.b64decode(request["request"]["_0"]["createListener"]["key"]) == shared
        answer = json.dumps({"response": {"forRequestIdentifier": 1, "_1": {"createListener": {"port": tunnel(shared)}}}})
        sealed = cipher(shared, None, b"ServerEncrypt-main").encrypt(nonce, answer.encode(), b"")
        send({"streamEncrypted": {"_0": base64.b64encode(sealed).decode()}})
        count += 1


if not os.path.exists(PAIRING):
    key = Ed25519PrivateKey.generate()
    with open(PAIRING, "wb") as new:
        plistlib.dump({"public_key": key.public_key().public_bytes_raw(), "private_key": key.private_bytes_raw(),
                       "identifier": str(uuid.uuid4()).upper(), "alt_irk": os.urandom(16)}, new)
serve(PHONE, pairing, PORT)
say("ready")
while True:
    time.sleep(1)
