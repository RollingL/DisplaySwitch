@echo off
rem Switch test for ONE monitor: switches it to HDMI 1 (17), waits 15 seconds,
rem then switches back. With several monitors it asks which one first.
rem The result is written to probe-switch-log.txt next to this file.
cd /d "%~dp0"
"%~dp0displayswitch-probe.exe" --switch-test 17 --log "%~dp0probe-switch-log.txt"
