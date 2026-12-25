@echo off
title Pepper / Coucou Dev Mode (Hot-Reload)
echo ====================================================
echo Stopping any running Coucou / port 1420 listener...
echo ====================================================
taskkill /IM coucou.exe /F >nul 2>&1
for /f "tokens=5" %%P in ('netstat -ano ^| findstr ":1420 " ^| findstr "LISTENING"') do (
  taskkill /PID %%P /F >nul 2>&1
)

echo.
echo Starting Tauri Dev Mode (offline Cargo + Vite HMR)...
echo - Frontend edits (src/*.ts, *.css): instant hot-reload
echo - Rust edits (src-tauri/src/*.rs): ~10-15s incremental rebuild
echo ====================================================
cd /d "%~dp0\windows"
set CARGO_NET_OFFLINE=true
npm run tauri dev
pause
