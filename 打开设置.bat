@echo off
setlocal
cd /d "%~dp0"
if exist "dist\SnapFlow.exe" (
    start "" "dist\SnapFlow.exe" --settings
) else (
    echo [SnapFlow] 未找到 dist\SnapFlow.exe，请先运行 build.ps1。
    pause
)