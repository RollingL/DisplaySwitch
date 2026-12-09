@echo off
rem Starts DisplaySwitch and writes a diagnostic log next to this file.
rem Quit DisplaySwitch from its tray menu first if it is already running.
cd /d "%~dp0"
set "DISPLAYSWITCH_LOG=%~dp0displayswitch-log.txt"
start "" "%~dp0displayswitch.exe"
