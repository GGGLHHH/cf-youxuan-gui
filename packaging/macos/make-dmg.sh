#!/usr/bin/env bash
# 在 Mac 上把两个架构的 release 构建合成一个通用 .app,再装进 DMG。
# 用法:先 cargo build --release -p cf-youxuan --target aarch64-apple-darwin 和 x86_64-apple-darwin,再运行本脚本。
set -euo pipefail
cd "$(dirname "$0")/../.."

VERSION=$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"(.*)".*/\1/')
APP_NAME="CF优选工具"
BUNDLE="dist/${APP_NAME}.app"
rm -rf dist && mkdir -p "${BUNDLE}/Contents/MacOS" "${BUNDLE}/Contents/Resources"

lipo -create \
  target/aarch64-apple-darwin/release/cf-youxuan \
  target/x86_64-apple-darwin/release/cf-youxuan \
  -output "${BUNDLE}/Contents/MacOS/cf-youxuan"

ICONSET=dist/AppIcon.iconset
mkdir -p "${ICONSET}"
for size in 16 32 128 256 512; do
  cp "packaging/icon/icon_${size}.png" "${ICONSET}/icon_${size}x${size}.png"
  double=$((size * 2))
  cp "packaging/icon/icon_${double}.png" "${ICONSET}/icon_${size}x${size}@2x.png"
done
iconutil -c icns "${ICONSET}" -o "${BUNDLE}/Contents/Resources/AppIcon.icns"
rm -rf "${ICONSET}"

cat > "${BUNDLE}/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>${APP_NAME}</string>
  <key>CFBundleDisplayName</key><string>${APP_NAME}</string>
  <key>CFBundleIdentifier</key><string>app.cfyouxuan.desktop</string>
  <key>CFBundleExecutable</key><string>cf-youxuan</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>${VERSION}</string>
  <key>CFBundleVersion</key><string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "${BUNDLE}/Contents/Info.plist"

# 没有 Apple 开发者证书,只做本机签名(ad hoc);第一次打开要在「系统设置 → 隐私与安全性」里点「仍要打开」
codesign --force --deep --sign - "${BUNDLE}"
codesign --verify --deep --strict "${BUNDLE}"

# 软件内升级用的压缩包;ditto 保留签名和权限
ditto -c -k --keepParent "${BUNDLE}" "dist/${APP_NAME}-${VERSION}.app.zip"

mkdir -p dist/dmg-root
cp -R "${BUNDLE}" dist/dmg-root/
ln -s /Applications dist/dmg-root/Applications
hdiutil create -volname "${APP_NAME}" -srcfolder dist/dmg-root -ov -format UDZO "dist/${APP_NAME}-${VERSION}.dmg"
rm -rf dist/dmg-root
ls -la dist
