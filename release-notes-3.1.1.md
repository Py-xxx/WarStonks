# WarStonks — Patch Notes

### ✨ New

- **Share your profit.** A **Share** button on Portfolio makes an image of your profit, best
  flips and profit over time, ready to paste in Discord. Show plat amounts or percentages only, and
  hide any items you'd rather keep to yourself.
- **Import from AlecaFrame is back.** It sits next to Import from WFM and remembers your public link
  after the first import. Purchases and sales come in; trades already in your log are skipped, so
  running it again adds nothing.

### ⚡ Improved

- **Price history is kept for good.** Old prices are compacted as they age instead of being deleted.
- **Prices you can actually sell at.** Opportunities showed what a patient seller might hope for, so
  one odd sale could make a 40p set look like 73p. Sell prices and part costs now come from what
  really sold this week, in Opportunities, Scanners, the Set planner, Ducats, Baro and Portfolio.
  Expect fewer flips on the board, and a slightly lower Portfolio value.
- **Opportunities stay current between scans.** Prices follow the newest sales WarStonks has, and
  each card shows the median sale and how many sold in 7 days.
- **Hourly history for every item,** not only the ones you've opened. It starts on 15 December and
  grows daily to a full month, filling in Charts and Best times to trade.
- **Fewer duplicate trades.** WarStonks is better at spotting the same trade coming from the game
  log, Warframe.Market and AlecaFrame. Both imports now tell you how many trades they added and
  how many they skipped.
- **Charts open on the finest detail.** Switching between 48h, 7d, 30d and 90d now picks the
  smallest bucket for that range.
- **Mark what you kept while importing.** Both imports can mark the buys they add as Kept, if you
  haven't sold them. It's off unless you turn it on.
- **The trade log holds still while you mark items as kept.** They stay in your filtered list until
  you change a filter or press Refresh.
- **Imports leave your listings alone.** Importing past trades no longer closes or shrinks a
  listing you have up today.

### 🐛 Fixed

- **Mods show up properly in the trade log again.** Warframe changed how it writes mod names, so
  trades appeared as "Sensate Shot (UNCOMMON RANK 0)". Existing entries repair themselves.
- **Sales of some blueprints now close their listing.** The game and Warframe.Market name some
  blueprints differently, such as Cinta Lower Limb. Those trades were logged without an item and
  left your listing open. Existing entries repair themselves.
- **Ranked mods and arcanes no longer look overpriced on the board.** Your listing is now compared
  with sales of the same rank.
- **Arcane sales close their listing.** The game no longer logs an arcane's rank, so a sale never
  matched your ranked listing. Now it closes the listing if it's your only one for that arcane and
  the price is close to what you listed it for.
