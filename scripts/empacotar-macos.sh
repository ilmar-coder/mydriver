#!/usr/bin/env bash
# Cria target/MyDriver.app universal (Apple Silicon + Intel).
# Uso: scripts/empacotar-macos.sh   (precisa dos alvos aarch64 e x86_64 do rustup)
set -euo pipefail
cd "$(dirname "$0")/.."
VERSAO=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  cargo build --release -p mydriver --target "$t"
done
APP=target/MyDriver.app
rm -rf "$APP"; mkdir -p "$APP/Contents/MacOS"
lipo -create -output "$APP/Contents/MacOS/mydriver" \
  target/aarch64-apple-darwin/release/mydriver target/x86_64-apple-darwin/release/mydriver
cat > "$APP/Contents/Info.plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>MyDriver</string>
<key>CFBundleDisplayName</key><string>MyDriver</string>
<key>CFBundleIdentifier</key><string>com.mydriver.app</string>
<key>CFBundleExecutable</key><string>mydriver</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>$VERSAO</string>
<key>CFBundleVersion</key><string>$VERSAO</string>
<key>LSMinimumSystemVersion</key><string>11.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSLocalNetworkUsageDescription</key><string>O MyDriver procura impressoras na rede local.</string>
<key>NSBonjourServices</key><array><string>_ipp._tcp</string><string>_ipps._tcp</string><string>_pdl-datastream._tcp</string><string>_printer._tcp</string></array>
</dict></plist>
PL
codesign --force --deep -s - "$APP"
echo "Pronto: $APP (v$VERSAO)"
