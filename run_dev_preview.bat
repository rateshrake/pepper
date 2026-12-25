@echo off
title Pepper / Coucou Web Dev Preview
echo ====================================================
echo Starting Vite Frontend Live Dev Server...
echo ====================================================
cd /d "%~dp0\windows"

echo Opening browser at http://127.0.0.1:1420/dev/island-preview.html ...
start "" "http://127.0.0.1:1420/dev/island-preview.html"

npx vite --open dev/island-preview.html
pause

