#!/bin/sh
# 在 Mac 上运行：编译 universal dylib 并打包成可导入 MicYou 的 plugin.zip
set -e
cd "$(dirname "$0")"
cc -dynamiclib -O2 -Wall -arch arm64 -arch x86_64 \
   -framework CoreGraphics -framework CoreFoundation \
   -o voicekey.dylib src/voicekey_mac.c -Isrc
codesign --force --sign - voicekey.dylib
codesign --verify --verbose=2 voicekey.dylib
rm -f plugin.zip
zip -r plugin.zip plugin.json panel.html voicekey.dylib
echo "完成: plugin.zip（在 MicYou 插件页「从文件安装插件」导入，装完重启 MicYou）"
