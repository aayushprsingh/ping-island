<img src="assets/icon.png" width="64" alt="">

# Ping Island

A small Windows widget that sits above the taskbar clock and shows your ping and whether your VPN is connected. Point at it and it opens into a larger panel with a graph, your VPN location and your speeds.

It is written in Rust with plain Win32 calls. It is one small exe with no installer.

![The bar when the connection is good, slow and down, the bar with speeds, and the open panel](assets/screenshots/overview.png)

## Download

Get the newest `ping-island-….zip` from the [releases page](https://github.com/afragerami/ping-island/releases/latest), unpack it and start `pingisland.exe`. The app isn't signed yet, so Windows may warn about an unknown publisher, and PCs with Smart App Control on may refuse to run it.

## What it does

**Bar and panel**
- Ping in green, amber or red, with VPN state and optional upload / download speeds
- Graphs for ping, traffic, apps and the last 24 hours (click the graph to switch)
- Up to three servers (click the ping to switch)
- Data used today and this month, also per Wi-Fi network, and per app for today (with exact app usage on)
- Choice of position, screen (or follow the mouse), colours, and light or dark

![Panel views: usage per app, the last 24 hours, a speed test, and the light theme](assets/screenshots/views.png)

**Alerts**
- Internet down, VPN dropped, websites not loading, slow connection, router down, weak Wi-Fi
- The app behind it, when your ping jumps because of a big download or upload
- An app that goes online for the first time, with a Block button (it learns your usual apps for 3 days first)
- DNS or IPv6 going around the VPN
- Another VPN location that is usually faster, at most once a day
- Your monthly data limit, at 80% and 100% (set it on the Data page, with the day your plan starts again)
- A lot of data in a short time on a phone hotspot or metered network
- Daily and weekly summaries
- Each one can be turned off, and they can show as normal Windows notifications too

![Six alerts: the kill switch blocking the internet, a DNS leak, the app slowing the connection down, a faster VPN location, a new app online, and the internet being back](assets/screenshots/alerts.png)

**Finding problems**
- "Where is it slow?" checks the router, VPN or provider, internet and DNS, and says which one is the problem
- Outage history, with the cause noted automatically
- Speed test with ping under load, jitter and packet loss
- Comparison of the VPN locations you use, per protocol and network
- A report as a .csv file, for example for your internet provider

<p>
  <img src="assets/screenshots/settings-problems.png" width="49%" alt="Settings: a check that says the internet provider is the slow part">
  <img src="assets/screenshots/settings-locations.png" width="49%" alt="Settings: VPN locations compared by ping, loss and speed">
</p>

**VPN**
- Kill switch: blocks internet access when the VPN is off, with a list of allowed apps. Works with any VPN that adds a network adapter to Windows (nearly all do; browser extensions and proxies don't)
- A list of apps that are always blocked
- A watch for apps that go around the VPN
- A check whether website lookups (DNS) or IPv6 can go around the VPN, without sending anything to the internet for it

<p>
  <img src="assets/screenshots/settings-vpn.png" width="49%" alt="Settings: the VPN page with the DNS and IPv6 leak checks">
  <img src="assets/screenshots/settings-alerts.png" width="49%" alt="Settings: a switch for each alert">
</p>

*The networks, addresses and numbers in the pictures are made up.*

## Using it

Run `pingisland.exe`. Point at the bar to open the panel, and double-click to keep it open. Right-click it, or its icon in the taskbar's hidden icons, for the settings. A few cards show you this on the first start.

Some parts need administrator rights: the kill switch, blocked apps and exact usage per app. The app asks Windows for them when you turn those on.

The kill switch is off by default. Try it at a moment when losing your connection doesn't matter. Connect your VPN once before you turn it on: the widget then learns its program and server, and lets those through so the VPN can reconnect. If your VPN still can't reconnect, add its app under App access.

## Building

You need [Rust](https://rustup.rs). The toolchain file picks the GNU version, so Visual Studio isn't needed.

```
cargo build --release
```

The result is `target\release\pingisland.exe`. Run the tests with `cargo test`.

It is made for Windows 11.

## What it sends

There is no account, no tracking and no server of its own. It contacts:

- the servers you choose to ping (8.8.8.8 by default) and your router (also its DNS port, without a question, for the leak check)
- your DNS server, to check that website names work (google.com by default)
- `ipinfo.io`, to show the VPN's location, only while a VPN is connected
- `speed.cloudflare.com`, only when you start a speed test
- `github.com`, to see if there is a new version, only if you switch on "Check for updates" (off by default) or check by hand, and to download it when you click "Update now" (GitHub sends the file from `release-assets.githubusercontent.com`)

Settings and history are kept in small files in `%LOCALAPPDATA%\Ping Island` (paste that into File Explorer to open it). They can contain your Wi-Fi name, so check them before sharing.

## Updating and removing

To hear about new versions, switch on "Check for updates" under About in the settings (the app also asks you once). When there is one, click "Update now": the app downloads it from this page, replaces itself and restarts. It never does that without your click. With the kill switch on, "Keep blocking if it closes" has to be on too, so that nothing gets out during the restart.

To update by hand, exit the app and replace `pingisland.exe` with the new one. Settings and history stay. When you update from 1.0.0, put the new exe in the same folder as the old one, so it finds them and moves them over.

To remove the app, switch off "Start with Windows" and "Start as admin at sign-in" in the settings, exit it, and delete the exe and the `%LOCALAPPDATA%\Ping Island` folder.

## Versions

See [CHANGELOG.md](CHANGELOG.md). The version is shown at the top left of the settings window.

## License

Copyright (C) 2026 Afra Gerami

Ping Island is free software under the [GNU General Public License, version 3](LICENSE). You can use, change and share it. If you pass on a copy, changed or not, free or paid, it has to stay under the same license and come with its source code. There is no warranty.

The license does not give trademark rights to the name "Ping Island" or its logo (section 7e). If you publish your own version, please give it a different name and icon.
