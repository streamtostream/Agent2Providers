@echo off
chcp 65001 >nul
cd /d "%~dp0"
title agent2api-providers build

echo ============================================
echo  构建 agent2api-providers 插件包
echo ============================================
echo.

rem MSVC 的 link.exe 存在就用默认工具链；否则退回已安装的 GNU 工具链
where link.exe >nul 2>&1
if errorlevel 1 goto USE_GNU

echo [1/2] 检测到 MSVC 链接器，使用默认工具链构建...
cargo build --release
goto BUILD_DONE

:USE_GNU
echo [1/2] 未找到 MSVC link.exe，使用 GNU 工具链构建...
cargo +1.99.1-x86_64-pc-windows-gnu build --release

:BUILD_DONE
if errorlevel 1 goto FAILED

echo.
echo [2/2] 打包成可安装 zip...
node scripts/pack.mjs --skip-build
if errorlevel 1 goto FAILED

echo.
echo ===== 构建成功 =====
echo 插件包在 dist\ 目录（可直接在网关界面安装）
pause
exit /b 0

:FAILED
echo.
echo ===== 构建失败 =====
echo 请根据上面的错误信息排查后重试
pause
exit /b 1
