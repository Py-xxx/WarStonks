# WarStonks — Patch Notes

### ⚡ Improved

- **Market is much faster.** Item pages, graphs and the Create Listing summary no longer sit
  loading for several seconds.
- **Create Listing shows saved figures first** for items you've viewed before, marked `cached`
  until the live ones arrive. The price is still only filled in from live data.
- **Trades updates right away** when you place, edit, close or remove an order.
- **No more freezes while Events load** or while a Discord alert is sending.

### 🐛 Fixed

- **Relic ROI and What To Farm Now could stay empty.** WarStonks now rebuilds its item catalog
  when relic drops are missing from it. Run a new Scanner pass afterwards.
- **Owned relics weren't updating from AlecaFrame.**
- **Inventory could show "No items match this filter"** while AlecaFrame was still loading.
  WarStonks now shows your last inventory until it catches up, using an encrypted copy kept on
  your PC. Turning AlecaFrame off deletes it.
- **Sign-in errors are readable**, and too many attempts now shows a countdown instead of a
  button that does nothing.
- **Events says when WFStat is down** and shows how old the data is. Refresh tells you whether
  it worked.
