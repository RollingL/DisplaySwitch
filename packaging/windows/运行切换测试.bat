@echo off
rem Switches the monitor to HDMI 1 (17), waits 15 seconds, then switches back.
rem The result is written to probe-switch-log.txt next to this file.
cd /d "%~dp0"
"%~dp0displayswitch-probe.exe" --switch-test 17 --log "%~dp0probe-switch-log.txt"
