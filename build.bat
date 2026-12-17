@echo off
chcp 65001 >nul
cd /d "%~dp0"
title OpenCode WASM 插件构建

echo ============================================
echo  构建 OpenCode Zen / Go WASM 插件包
echo ============================================
echo.

rem Use installed GNU toolchain; MSVC link.exe is missing on this machine.
set RUSTUP_TOOLCHAIN=1.99.1-x86_64-pc-windows-gnu

echo [1/2] 构建 OpenCode Zen ...
node wasm/build.mjs opencode
if errorlevel 1 goto FAILED

echo.
echo [2/2] 构建 OpenCode Go ...
node wasm/build.mjs opencode-go
if errorlevel 1 goto FAILED

echo.
echo ===== 构建成功 =====
echo 插件包在 wasm\dist\ 目录（未签名开发包，本地自用无需签名）
echo Install: Agent2API - Plugins - More - Install from file
pause
exit /b 0

:FAILED
echo.
echo ===== 构建失败 =====
echo 请根据上面的错误信息排查后重试
pause
exit /b 1
