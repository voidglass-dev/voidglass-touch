@echo off
setlocal EnableExtensions
title Voidglass Touch
rem Voidglass Touch launcher. Unofficial fork of StarDeck; see README-FIRST.txt.
rem Everything is resolved relative to this file, so the extracted folder can
rem live anywhere. Extra arguments are forwarded to voidglass-touch.exe, e.g.
rem   Start-VoidglassTouch.bat --profile "Voidglass Touch Plus"
rem A forwarded --host/--port/--plugin/--bundle/--edits overrides the defaults
rem below (the last value wins). No --demo is passed: the Telemetry
rem selector's saved choice decides (first run: demo off, the real
rem game); a forwarded --demo data/deaths/off overrides the saved
rem mode for that launch only. The server opens this PC's browser itself
rem (--open) once it is listening, on the actual port.

set "ROOT=%~dp0"
set "APP=%ROOT%voidglass-touch.exe"
set "PLUGIN=%ROOT%sc-streamdeck.exe"
set "BUNDLE=%ROOT%com.cloudimperiumgames.stardeck.sdPlugin"

if not defined LOCALAPPDATA set "LOCALAPPDATA=%USERPROFILE%\AppData\Local"
set "EDITS_DIR=%LOCALAPPDATA%\VoidglassTouch"
set "EDITS=%EDITS_DIR%\edits.json"

if not exist "%APP%" goto :missing
if not exist "%PLUGIN%" goto :missing
if not exist "%BUNDLE%\manifest.json" goto :missing
if not exist "%BUNDLE%\sc-streamdeck.exe" goto :missing

if not exist "%EDITS_DIR%" mkdir "%EDITS_DIR%"
if not exist "%EDITS_DIR%" (
  echo Could not create "%EDITS_DIR%" for your edits and plugin-wide settings.
  echo Check that your user profile folder is writable, then try again.
  pause
  exit /b 1
)

echo Voidglass Touch - unofficial touchscreen MFD for Star Citizen
echo Keep this window open while you play. Press Ctrl+C here to stop.
echo Private network only: never port-forward it or allow Public firewall access.
echo Do not share screenshots of pairing codes, links or QR codes.
echo.

rem The server opens this PC's browser itself once it is listening
rem (--open), so a failed start opens no dead tab. The old minimised
rem PowerShell poller vanished without opening anything on a real PC.
"%APP%" --host 0.0.0.0 --port 8642 --bundle "%BUNDLE%" --plugin "%PLUGIN%" --edits "%EDITS%" --open %*
set "EXITCODE=%ERRORLEVEL%"

echo.
if "%EXITCODE%"=="0" (
  echo Voidglass Touch stopped.
) else (
  echo Voidglass Touch stopped with error code %EXITCODE%.
  echo Common causes: the port already in use by another copy, or the
  echo folder was moved or partly deleted. See README-FIRST.txt.
  pause
)
exit /b %EXITCODE%

:missing
echo Voidglass Touch cannot start: part of the package is missing.
echo Expected next to this file:
echo   voidglass-touch.exe
echo   sc-streamdeck.exe
echo   com.cloudimperiumgames.stardeck.sdPlugin\manifest.json
echo   com.cloudimperiumgames.stardeck.sdPlugin\sc-streamdeck.exe
echo.
echo Extract the whole zip to a folder first - do not run it from inside
echo the zip - and keep the folder together. See README-FIRST.txt.
pause
exit /b 1
