@echo off
title Pepper / Coucou Windows
echo ====================================================
echo Starting Pepper (Coucou for Windows)...
echo ====================================================
cd /d "%~dp0"

if not exist "windows\bin\coucou.exe" (
    echo [ERROR] windows\bin\coucou.exe not found.
    pause
    exit /b 1
)

start "" "windows\bin\coucou.exe"
echo [SUCCESS] Pepper is running!
echo Look at the top-centre of your screen (desktop notch/island) and in your taskbar system tray.
timeout /t 3 /nobreak >nul
exit /b 0

