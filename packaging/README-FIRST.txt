Voidglass Touch for Windows
==========================

This unofficial, independent StarDeck fork adds a browser deck,
local pairing and layout editing for Star Citizen. Free, unsupported,
non-commercial and for Star Citizen only. Neither endorsed nor
supported by Roberts Space Industries or Cloud Imperium Games.

Before launch
-------------
Use 64-bit Windows 10 or later, Star Citizen with telemetry and a
modern browser on your trusted home network. Paired screens see
game data and can send actions. Traffic is unencrypted. Never use
public Wi-Fi or forward port 8642.

Get the Windows zip from https://github.com/voidglass-dev/voidglass-touch/releases
In PowerShell in your download folder, run

  Get-FileHash .\VoidglassTouch-windows.zip -Algorithm SHA256

Compare all 64 characters with the release notes. Stop on a mismatch.
The sidecar checks consistency. Neither proves safety or authorship.
These programs are unsigned. For SmartScreen or Firefox warnings,
check the source and hash. If unsure, stop. Leave Defender detections
quarantined and report suspected false alarms to Microsoft. Never
disable protection or add exclusions.

Start and pair
--------------
1. Extract everything to a fresh folder. Double-click voidglass-touch.exe
   without arguments. Keep the console open. A Terminal icon is normal.
   Allow Private networks only in Windows Firewall. The optional
   Start-VoidglassTouch.bat forwards advanced arguments.
2. The PC browser should pair automatically. Otherwise open the latest
   This PC link or enter the current code at http://localhost:8642/
   The Manual address gives restricted access even on the PC.
3. On the PC choose Telemetry > Demo data to practise. Choose Pair
   device. On your tablet, phone or second computer scan the QR code
   or use the Manual address and code. Codes work once for 10 minutes.
   Keep all codes, QR images and links private.
4. In Star Citizen open Options > Comms, FOIP, VR & Head Tracking.
   Enable Game Telemetry and Game Telemetry Actions. Normal play needs
   no user.cfg edit. Select Live game data on the PC. The first launch
   defaults to live. Later launches remember the mode.
   https://developers.robertsspaceindustries.com/resources/streamdeck/options/

Using the deck
--------------
Wait for fresh values. Stop pressing if grey or STALE. Commands may
still work. Tap keys or drag dials sideways. Hold dangerous controls
continuously for about 1.5 seconds. Release early to cancel.

On the PC, Edit layout changes controls. Wait for Saved. Reset layout
keeps shared settings and theme. App settings > Global plugin settings
> Game connection reads the game profile by default. For manual entry,
untick Read the passphrase from the game. Use the telemetry passphrase
only. Paired App settings covers dials and wake. If the screen locks,
adjust Auto-Lock temporarily.

Revoke devices ends all sessions and replaces the code. Sessions last
up to 12 hours. Press Ctrl+C in the console to stop. Use a fresh folder
for each version. Do not mix files.

Data and reports
----------------
No app account, analytics or cloud service. Removing the app leaves
%LOCALAPPDATA%\VoidglassTouch\, including any typed passphrase in
plain text. After stopping, delete that folder and clear site data in
each browser separately. Backups and the game profile remain.

Provided as is. The only support, privacy and security contact is
https://github.com/voidglass-dev/voidglass-touch/issues
Issues are public. No private support or guaranteed reply, fix or
timeline. Do not send fork reports to RSI or CIG. Include version,
Windows version, browser, device and safe steps. Redact logs. Never
post personal data, credentials, pairing details or exploit details.

See LICENSE, LICENSES, NOTICE, TRADEMARKS.md and THIRD_PARTY_LICENSES.md.
