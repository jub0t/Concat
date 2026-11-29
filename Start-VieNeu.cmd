@echo off
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\start-vieneu.ps1"
if errorlevel 1 (
    echo.
    echo VieNeu-TTS server stopped with an error. See the message above.
    pause
)
