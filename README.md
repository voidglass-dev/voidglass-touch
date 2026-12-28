<p align="center"><img src="docs/assets/voidglass-touch-lockup.svg" width="440" alt="Voidglass Touch"></p>

<p align="center"><strong>Your Star Citizen flight deck, on the touchscreen you already own.</strong></p>

Voidglass Touch is a port/fork of [StarDeck](https://github.com/cig-oss/sc-stardeck-plugin) that runs its live keys and dials in a browser — on a tablet, phone or second monitor — instead of Elgato Stream Deck hardware. No Stream Deck, no extra software to buy: run one program on your gaming PC, scan a QR code, and fly.

<p align="center"><strong><a href="https://github.com/voidglass-dev/voidglass-touch/releases">⬇ Download Voidglass Touch for Windows</a></strong> &nbsp;·&nbsp; Free &nbsp;·&nbsp; No Stream Deck required</p>

![Voidglass Touch Plus XL flight deck on a tablet, showing live shield, hull, fuel and speed keys](docs/assets/tablet-plus-xl.png)

<p align="center"><em>Plus XL deck on a tablet — 36 keys, 6 dial strips, 9 pages.</em></p>

## Why pilots use it

- **Live ship data at a glance** — shields, hull, fuel, speed, quantum and operator mode update in real time from Star Citizen Telemetry.
- **Touch keys and dials** — tap keys, drag dial strips sideways to scrub values like speed limiter and shield balance.
- **Pages for every job** — Flight, Ship, Ship Weapons, Ship IFCS, On Foot, Social, Mining, Salvage and Scanning.

https://github.com/user-attachments/assets/a719e672-419d-471d-8b76-98e03003779c

<p align="center"><em><a href="https://github.com/user-attachments/assets/a719e672-419d-471d-8b76-98e03003779c">▶ Watch the 45-second live demo</a> — a few seconds on each page: Flight, Ship, Ship Weapons, Ship IFCS, On Foot, Social, Mining, Salvage and Scanning.</em></p>

- **Layouts for every screen** — Plus XL for a big tablet or second monitor, Mobile and Neo for phones and small displays. Each paired device remembers its own profile.

<p align="center"><img src="docs/assets/phone-mobile.png" width="760" alt="Voidglass Touch Mobile flight deck on a phone, showing shield, hull, speed and quantum travel keys"></p>

<p align="center"><em>Mobile deck on a phone — the essentials, sized for a small screen.</em></p>

- **Make it yours** — edit the layout on your PC, swap actions, tune each key, and pick a manufacturer theme that follows the ship you're flying.
- **Dangerous keys stay dangerous** — eject, self-destruct and emergency exit need a deliberate press-and-hold. Let go and nothing happens.
- **Demo mode built in** — explore the whole deck with simulated data before you ever connect it to the game.

## Get flying in three steps

You need 64-bit Windows 10 or later on your gaming PC, Star Citizen, and a tablet, phone or second screen on the same home network.

1. **Download and run.** From the [Releases page](https://github.com/voidglass-dev/voidglass-touch/releases) linked above, download `VoidglassTouch-windows.zip`, extract it to a new folder, and double-click **voidglass-touch.exe**. Keep the console window open, and allow firewall access on **Private networks only**.
2. **Pair your screen.** The deck opens in your PC browser automatically. Choose **Pair device**, then scan the QR code with your tablet or phone. That's it — the deck is live on that screen.
3. **Turn on telemetry.** In Star Citizen, open **Options → Comms, FOIP, VR & Head Tracking** and [enable Game Telemetry and Game Telemetry Actions](https://developers.robertsspaceindustries.com/resources/streamdeck/options/). Back in Voidglass Touch, select **Live game data** — or stay in **Demo data** to practise safely first.

> First launch defaults to live data; later launches remember your choice. Normal play needs no `user.cfg` changes.

### Good to know

- The programs are unsigned, so your browser may warn you when you download the zip. Only run a zip you downloaded from this project's Releases page, and check its SHA-256 against the release notes if you want to be sure:
  `Get-FileHash .\VoidglassTouch-windows.zip -Algorithm SHA256`
- Pairing codes work once and expire after 10 minutes. Keep codes, links and QR images private.
- On the PC, **Edit layout** changes keys and actions (wait for **Saved**). **Reset layout** clears layout and per-key edits but keeps shared settings and theme. On a paired screen, tap the profile name to switch layouts; **App settings** there affects only that device.
- Your tablet or phone may turn its screen off after a short time. If that happens while you fly, go to that device's display settings and set its screen timeout (sometimes called Auto-Lock) to a longer time, or to Never, while you play. You can change it back afterwards.
- **Stop pressing if you see STALE.** Grey values can be old while commands still work.

## Safety, privacy and support

- **Trusted home network only.** Traffic is unencrypted: never forward port 8642, never use public Wi-Fi. Paired devices can see game data and send actions, so only pair screens you control. **Revoke devices** signs everyone out and replaces the code.
- No account, no analytics, no cloud service. A telemetry passphrase you enter is saved in plain text on your PC, in `%LOCALAPPDATA%\VoidglassTouch\` — delete that folder and clear browser site data to remove everything. Press **Ctrl+C** in the console to stop the program.
- **Free, unofficial and unsupported.** Voidglass Touch is provided as is, with no guarantee of a reply, fix or timeline. [GitHub Issues](https://github.com/voidglass-dev/voidglass-touch/issues) is the only support, privacy and security contact, and reports there are public — never post personal data, credentials, pairing details, settings files or exploit details. Include your version, Windows version, device, browser and safe reproduction steps.
- This project is unofficial and independent. It is neither endorsed nor supported by Roberts Space Industries or Cloud Imperium Games. Don't send fork reports to RSI or CIG.

## Credits and licence

Voidglass Touch is a fork of [StarDeck](https://github.com/cig-oss/sc-stardeck-plugin), adding the browser touch deck, local pairing and layout editing. All credit for the original actions, profiles and telemetry work goes to the StarDeck and RSI teams; this fork exists under their published licence for free, non-commercial, Star Citizen use only.

[Licence](LICENSE) · [Notices](NOTICE) · [Artwork](tools/sc-icons/LICENSE.md) · [Trademarks](TRADEMARKS.md) · [Third-party licences](THIRD_PARTY_LICENSES.md) · [Full texts](THIRD_PARTY_NOTICES.txt)
