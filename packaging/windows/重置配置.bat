@echo off
rem Deletes DisplaySwitch's settings so the next start is like a first start.
rem Quit DisplaySwitch from its tray menu before running this.
del "%APPDATA%\dev.displayswitch.desktop\config.json" 2>nul
del "%LOCALAPPDATA%\dev.displayswitch.desktop\capabilities.json" 2>nul
echo Settings removed.
pause
