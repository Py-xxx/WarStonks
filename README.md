# WarStonks

**A free Windows companion app for trading on Warframe.Market.**

WarStonks shows what an item is likely to sell for, watches the prices you care about, finds
sets and relics worth your time, manages your listings and keeps track of the platinum you make.

[![Windows](https://img.shields.io/badge/platform-Windows-0f172a?style=flat-square)](https://github.com/Py-xxx/WarStonks/releases)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-blue?style=flat-square)](LICENSE)
[![Auto Updates](https://img.shields.io/badge/updates-automatic-15803d?style=flat-square)](https://github.com/Py-xxx/WarStonks/releases)
[![Built with Tauri](https://img.shields.io/badge/built%20with-Tauri%202-24c8db?style=flat-square&logo=tauri)](https://tauri.app/)
[![Data: warframe.market](https://img.shields.io/badge/data-warframe.market-f97316?style=flat-square)](https://warframe.market/)
[![6 Languages](https://img.shields.io/badge/languages-EN%20DE%20ES%20FR%20PT%20中文-8b6fff?style=flat-square)](#languages-alecaframe-and-backups)

![WarStonks Home page](Resources/pics/home.png)

> **WarStonks is free, open-source software** licensed under the [GNU GPL-3.0](LICENSE) — use,
> study, modify, and redistribute it under those terms. The name *"WarStonks"*, the *"py."*
> identity, and the project's branding/logos are **not** licensed: if you fork and redistribute
> a modified version, please rename it and don't present it as official.
>
> ⚠️ **Only download official builds** from [GitHub Releases](https://github.com/Py-xxx/WarStonks/releases)
> or https://pyth.co.za/get/. WarStonks signs into your Warframe.Market account —
> unofficial builds could be tampered with to steal credentials. See [`NOTICE.md`](NOTICE.md)
> and [`PRIVACY.md`](PRIVACY.md).

## Download

Grab the latest Windows installer (`.exe`) from
**[Releases](https://github.com/Py-xxx/WarStonks/releases)** or
**[https://pyth.co.za/get](https://pyth.co.za/get)** — install once and the app
updates itself from there. (Skip the source-code zip unless you're building it yourself.)

## What it does

- Suggests entry and exit prices for items, with liquidity, trend and risk.
- Alerts you when a watched item reaches your price.
- Scans for sets worth building and relics worth running.
- Manages your Warframe.Market listings and flags the ones that have drifted.
- Detects your in-game trades and keeps a profit ledger.
- Keeps your data on your PC. There is no WarStonks account and no telemetry.

## Home and Market

**Home** collects what needs attention: watchlist items at your target, listings that need work,
events about to end, fissures that match relics you own and your recent trades.

**Market** is where you look up an item. The overview shows the cheapest sellers (with a button
that copies the whisper), the 24-hour move, suggested entry and exit prices, flip margin,
liquidity, trend, risk, the best times of day to trade and, for sets, the parts and where they
drop.

![Market overview](Resources/pics/marketSummary.png)

**Charts** shows price history with entry and exit zones, the order book and a suggested action.

![Market charts](Resources/pics/marketCharts.png)

## Watchlist and alerts

Add an item with a target price. WarStonks keeps checking it while the app is running and marks
how close the market is.

![Watchlist](Resources/pics/watchlist.png)

Alerts can play a sound, show a desktop notification or post to a Discord webhook. You choose
which events use which channel: watchlist hits, detected trades, in-game private messages
(who messaged you, never what they wrote), underpriced listings, listings that
need work, Smart Manage price changes, stale scans and app updates.

![Notification panel](Resources/pics/notifications.png)
![Notification settings](Resources/pics/notificationSettings.png)

## Scanners and Opportunities

The **Arbitrage** scanner compares the price of each set with the price of its parts. Open a
result to see what to buy and add the parts to your watchlist.

![Arbitrage scanner](Resources/pics/scannersArbitrage.png)

The **Relic ROI** scanner ranks relics by the platinum an average run is worth, with each drop's
chance and price.

![Relic ROI scanner](Resources/pics/scannersRelicRoi.png)

A scan covers a large part of the market and takes a while. An optional daily auto-scan is off
until you turn it on.

**Opportunities** (the overview is in beta) turns your last scan and your inventory into cards:
complete a set, sell your parts, farm a missing piece or flip a set. Each card shows its
reasoning and confidence, and you can filter by budget. A side panel watches for listings priced
well below the recommended price.

![Opportunities overview](Resources/pics/opportunities.png)

**What To Farm Now** ranks the relics you own, either by what their parts sell for or by what
they add towards your sets. It needs AlecaFrame to know your relics.

![What To Farm Now](Resources/pics/opportunitiesFarmNow.png)

## Inventory

The **Set Completion Planner** lists the sets you have started, what the missing parts cost, what
the finished set sells for and the profit. For a finished set it also knows what you have
already listed:

| Button or label | Meaning |
| --- | --- |
| **Sell Now** | The set is not listed yet. |
| **+N to listing** | You own more sets than you have listed. |
| **Already listed** | Your listing covers every set you own. |
| **Listed (hidden)** | It is listed, but the listing is hidden. |

![Set Completion Planner](Resources/pics/InvSetCompletion.png)

With [AlecaFrame](#languages-alecaframe-and-backups) you also get tabs for **Parts**, **Mods**,
**Arcanes** and **Owned Relics**. Parts, mods and arcanes show what they are worth. Open a relic
to see its drops, their chances and the expected value per crack.

![Parts inventory](Resources/pics/invParts.png)
![Mods inventory](Resources/pics/invMods.png)
![Arcanes inventory](Resources/pics/invArcanes.png)
![Relic drop table](Resources/pics/invRelics.png)

When WarStonks detects a trade, your items and platinum update straight away instead of waiting
for AlecaFrame's next sync.

Without AlecaFrame you get a single Inventory tab that you maintain yourself, with an
experimental import from screenshots.

## Trades

Sign in to Warframe.Market to create, edit, hide, remove and mark your sell and buy orders as
sold from inside the app. Each order shows the current market price next to yours.

![Sell and buy orders](Resources/pics/trades.png)

When you create a listing you see a suggested price and the state of the market. If you already
have the same listing (same buy or sell side, item, price, rank and variant), the app warns you
and offers to increase its quantity instead.

![Create listing](Resources/pics/createListing.png)

**Listing Health** scores each sell order, estimates how long it will take to sell and points out
price wars.

![Listing Health](Resources/pics/tradesHealth.png)

**Auto buy order** is an optional switch that keeps your buy orders in step with your watchlist.

### Trade detection

WarStonks reads Warframe's own log file to notice completed trades, so the game has to run on the
same PC and you need to be signed in. **Import from WFM** in the Trade Log brings in trades from
your Warframe.Market history.

A detected trade also **updates your listing on Warframe.Market**: it lowers the quantity or
closes the listing. This happens only when exactly one listing matches the item, rank and trade
direction, and the trade is not larger than the listing. This is always on.

### Smart Manage (beta)

Smart Manage can reprice your sell listings for you. It is **off until you turn it on**, for all
sell listings or one at a time, and it works while the app is running.

- Choose conservative, balanced or aggressive pricing.
- Set a minimum margin, a daily limit on changes and a minimum time between them.
- Give a listing a lowest and highest price it may use.
- It will not go below your cost when it knows it, which needs at least two logged buys of the
  item.
- It holds back during price wars and when it does not have enough data.

The activity list shows every change and every decision to hold.

![Strategy page](Resources/pics/strategy.png)

## Portfolio

**P&L Summary** shows realized profit, win rate, average margin and hold time, a profit curve and
your open positions, over 7, 30 or 90 days or all time.

![Profit and loss](Resources/pics/PorfolioPnL.png)

**Trade Log** is the full ledger. Filter it, or mark a purchase as **Keep Item** so it is left out
of your trading profit.

![Trade log](Resources/pics/tradeLog.png)

## Events

World cycles, fissures, Baro Ki'Teer, Prime Resurgence, sorties, archon hunts, invasions,
Nightwave, Steel Path, news and sales. While Baro is in a relay, his stock is shown with what
each item resells for.

![Events overview](Resources/pics/eventsOverview.png)

<details>
<summary>More Events screenshots</summary>

![Fissures](Resources/pics/eventsFissures.png)
![Vendors](Resources/pics/eventsVendors.png)
![Activities](Resources/pics/eventsActivities.png)
![Nightwave and Steel Path](Resources/pics/eventsNightwave.png)
![News and sales](Resources/pics/eventsNews.png)

</details>

## Languages, AlecaFrame and backups

**Languages:** English, Deutsch, Español, Français, Português (BR) and 简体中文. Translations are
still in beta.

**AlecaFrame (optional):** WarStonks reads the data AlecaFrame saves on your PC, so AlecaFrame
needs to be running alongside the game. It adds your inventory, owned relics with refinement
levels, and your platinum, credits, endo and Regal Aya balances.

![AlecaFrame settings](Resources/pics/settings.png)

**Import & Export:** app data and market data are saved as separate files. Your Discord webhook
and AlecaFrame link are never included. Importing replaces the matching data.

## For developers

WarStonks is a Tauri 2 app: React 19, TypeScript 5, Vite 5, Tailwind CSS 4 and Zustand 5 on the
front, Rust and SQLite on the back. It uses the Warframe.Market and warframestat.us APIs, with
rate-limited requests.

```bash
pnpm install
pnpm tauri dev      # full app (requires the Rust toolchain)

pnpm test           # frontend tests (Node test runner)
pnpm run test:rust  # Rust tests
```

Contributions, bug reports and feedback are welcome. The fastest way to reach us is the
**Join Discord** button in the app.
