#!/bin/sh
# Adds songs to a stand-in iPhone, all the way: pairing, tunnel, files, library, restart. Needs root.
set -eu
cd "$(dirname "$0")/.."
python=${PYTHON:-python3}
cargo build --examples
for strict in "" 1; do
    phone=$(mktemp -d)
    mkdir -p "$phone/media/iTunes_Control/iTunes"
    library="$phone/media/iTunes_Control/iTunes/MediaLibrary.sqlitedb"
    target/debug/examples/library "$library"
    STRICT=$strict "$python" tests/fake_iphone.py "$phone/media" "$phone/pairing.plist" >"$phone/log" 2>&1 &
    iphone=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do grep -q ready "$phone/log" && break; sleep 1; done
    target/debug/examples/add "$phone/pairing.plist" tests/audio/full.mp3 tests/audio/pcm.wav || { cat "$phone/log"; kill $iphone; exit 1; }
    kill $iphone
    cat "$phone/log"
    grep -q "asked to Restart" "$phone/log"
    "$python" - "$phone/media" <<'PYTHON'
import os, sqlite3, sys
root = sys.argv[1]
db = sqlite3.connect(root + "/iTunes_Control/iTunes/MediaLibrary.sqlitedb")
assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
new = db.execute("SELECT title, path || '/' || location, file_size FROM item JOIN item_extra USING (item_pid) JOIN base_location USING (base_location_id) WHERE path LIKE 'iTunes_Control/Music/F%'").fetchall()
assert sorted(title for title, _, _ in new) == ["Late Night", "pcm"], new
for title, path, size in new:
    assert os.path.getsize(f"{root}/{path}") == size, path
print("all there")
PYTHON
done
