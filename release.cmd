@echo off
rem Build, sign and publish a WarStonks release. Add --dry-run to publish nothing.
cd /d "%~dp0"
node scripts\release.mjs %*
pause
