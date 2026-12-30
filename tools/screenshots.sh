#!/bin/sh
# Takes a picture of every screen in the simulator, into shots/.
set -u
cd "$(dirname "$0")/.."
app=build/Build/Products/Debug-iphonesimulator/LoadIn.app
device=$(xcrun simctl list devices available | grep -m1 'iPhone 17 Pro (' | sed -E 's/.*\(([0-9A-F-]{36})\).*/\1/')
mkdir -p shots
xcrun simctl boot "$device" 2>/dev/null
xcrun simctl bootstatus "$device" -b >/dev/null
xcrun simctl status_bar "$device" override --time 9:41 --batteryState charged --batteryLevel 100 --wifiBars 3
xcrun simctl install "$device" "$app"
shoot() { # name, appearance
    xcrun simctl ui "$device" appearance "$2"
    xcrun simctl terminate "$device" com.mcvindle.loadin 2>/dev/null
    xcrun simctl launch "$device" com.mcvindle.loadin -demo "$1" >/dev/null
    sleep 5
    xcrun simctl io "$device" screenshot "shots/$1-$2.png" >/dev/null 2>&1
}
for name in empty songs added setup settings edit all copying restarting offline again; do
    shoot "$name" light
done
for name in empty songs setup edit; do
    shoot "$name" dark
done
ls shots
