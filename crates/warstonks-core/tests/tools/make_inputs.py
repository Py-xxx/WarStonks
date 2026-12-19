"""Builds the warstonks-core golden fixture inputs.

Statistics: rebuilt as raw WFM /v1/items/{slug}/statistics bodies from the Mac's cached
market_observatory.sqlite (11 Dec 2026). Order books, snapshot histories, hourly history and catalog
facts: hand-built, deterministic. No network.
"""
import json, os, random, sqlite3, sys
from datetime import datetime, timedelta, timezone

DB = sys.argv[1]
OUT = sys.argv[2]
db = sqlite3.connect(DB)

FIELDS = ["volume", "min_price", "max_price", "open_price", "closed_price", "avg_price", "wa_price",
          "median", "moving_avg", "donch_top", "donch_bot"]


def wfm_dt(stored):
    # stored "2026-12-09T20:00:00Z" -> WFM style "2026-12-09T20:00:00.000+00:00"
    return stored.replace("Z", ".000+00:00")


def rows_for(slug, variant):
    cur = db.execute(
        f"SELECT domain_key, source_kind, bucket_at, {', '.join(FIELDS)} FROM statistics_cache "
        "WHERE slug=? AND variant_key=? ORDER BY domain_key, bucket_at, source_kind", (slug, variant))
    return cur.fetchall()


def fetched_at(slug, variant="base"):
    return db.execute("SELECT max(fetched_at) FROM statistics_cache WHERE slug=? AND variant_key=?",
                      (slug, variant)).fetchone()[0]


def statistics_body(slug, variants, decoy_rank=None, omit_rank_for_base=False):
    """variants: list of (variant_key, mod_rank or None)."""
    closed = {"48hours": [], "90days": []}
    live = {"48hours": [], "90days": []}
    n = 0
    for variant, rank in variants:
        for row in rows_for(slug, variant):
            domain, kind, bucket = row[0], row[1], row[2]
            rec = {"datetime": wfm_dt(bucket)}
            for name, value in zip(FIELDS, row[3:]):
                if value is not None:
                    rec[name] = value
            n += 1
            rec["id"] = f"{slug[:6]}{n:06d}"
            if rank is not None or not omit_rank_for_base:
                rec["mod_rank"] = rank if rank is not None else 0
            if kind == "closed":
                closed[domain].append(rec)
            else:
                rec["order_type"] = "buy" if kind == "live_buy" else "sell"
                live[domain].append(rec)
            if decoy_rank is not None and variant == variants[0][0]:
                decoy = dict(rec)
                decoy["mod_rank"] = decoy_rank
                for name in ("min_price", "max_price", "open_price", "closed_price", "avg_price",
                             "wa_price", "median", "moving_avg", "donch_top", "donch_bot"):
                    if name in decoy:
                        decoy[name] = round(decoy[name] * 3.5, 1)
                n += 1
                decoy["id"] = f"{slug[:6]}{n:06d}"
                (closed if kind == "closed" else live)[domain].append(decoy)
    return {"payload": {"statistics_closed": closed, "statistics_live": live}}


def latest_price(slug, variant="base"):
    row = db.execute(
        "SELECT median FROM statistics_cache WHERE slug=? AND variant_key=? AND source_kind='closed' "
        "AND median IS NOT NULL ORDER BY bucket_at DESC LIMIT 1", (slug, variant)).fetchone()
    return row[0] if row else 20.0


def orders_body(seed, price, rank=None, sellers=18, buyers=8, wall=False, all_hidden=False,
                status_mix=True, sell_start=0.92, buy_start=0.80, buy_qty=3):
    rng = random.Random(seed)
    data = []
    statuses = ["ingame", "ingame", "ingame", "online", "offline"] if status_mix else ["ingame"]
    for i in range(sellers):
        plat = max(1.0, round(price * (sell_start + 0.035 * i + rng.uniform(0, 0.02))))
        qty = 1 + rng.randrange(4)
        if wall and i == 2:
            qty = 120
        data.append({
            "id": f"s{seed}{i:03d}", "type": "sell", "platinum": plat, "quantity": qty,
            "perTrade": 1, "rank": rank, "visible": not all_hidden and (i % 11 != 7),
            "updatedAt": f"2026-12-{10 + i % 2:02d}T{(i * 3) % 24:02d}:15:00.000+00:00",
            "user": {"ingameName": f"Seller{seed}_{i:02d}", "slug": f"seller{seed}-{i:02d}",
                     "status": statuses[i % len(statuses)]},
        })
    for i in range(buyers):
        plat = max(1.0, round(price * (buy_start - 0.01 * i)))
        data.append({
            "id": f"b{seed}{i:03d}", "type": "buy", "platinum": plat, "quantity": 1 + rng.randrange(buy_qty),
            "perTrade": 1, "rank": rank, "visible": not all_hidden,
            "updatedAt": "2026-12-11T12:00:00.000+00:00",
            "user": {"ingameName": f"Buyer{seed}_{i:02d}", "slug": None,
                     "status": statuses[(i + 1) % len(statuses)]},
        })
    # One order for another rank and one without a name: both must be dropped.
    data.append({"id": f"x{seed}", "type": "sell", "platinum": 1.0, "quantity": 1, "perTrade": 1,
                 "rank": 9 if rank is None else None, "visible": True,
                 "user": {"ingameName": "OtherRank", "status": "ingame"}})
    data.append({"id": f"y{seed}", "type": "sell", "platinum": 2.0, "quantity": 1, "perTrade": 1,
                 "rank": rank, "visible": True, "user": {"status": "ingame"}})
    return {"apiVersion": "0.18.4", "data": data}


def iso(dt):
    return dt.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def parse(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def snapshot(at, lowest, median, highest, sell_count, sell_qty, buy_count, buy_qty, near_count,
             near_qty):
    spread = None if lowest is None or highest is None else lowest - highest
    spread_pct = None if spread is None or not lowest else spread / lowest * 100.0
    pressure = None
    if sell_qty > 0 and buy_count > 0:
        pressure = (buy_qty / sell_qty) * 0.7 + (buy_count / max(sell_count, 1)) * 0.3
    return {
        "capturedAt": iso(at), "lowestSell": lowest, "medianSell": median, "highestBuy": highest,
        "spread": spread, "spreadPct": spread_pct, "sellOrderCount": sell_count,
        "sellQuantity": sell_qty, "buyOrderCount": buy_count, "buyQuantity": buy_qty,
        "nearFloorSellerCount": near_count, "nearFloorQuantity": near_qty,
        "uniqueSellUsers": sell_count, "uniqueBuyUsers": buy_count, "pressureRatio": pressure,
        "entryDepth": float(near_qty), "exitDepth": float(buy_qty), "depthLevels": [],
    }


def steady_history(seed, end, price, count=14, step_hours=1.5):
    rng = random.Random(seed)
    out = []
    for i in range(count, 0, -1):
        at = end - timedelta(hours=step_hours * i)
        low = round(price * (0.95 + rng.uniform(-0.03, 0.03)))
        out.append(snapshot(at, low, round(price * 1.1), round(price * 0.8), 15 + rng.randrange(4),
                            30 + rng.randrange(10), 6 + rng.randrange(3), 10 + rng.randrange(5),
                            3 + rng.randrange(2), 6 + rng.randrange(3)))
    return out


def manipulated_history(end, price):
    out = []
    for i in range(12, 0, -1):
        at = end - timedelta(minutes=40 * i)
        k = 12 - i  # 0..11
        low = round(price * (1.0 - 0.04 * k))
        sell_qty = max(3, 40 - 4 * k)
        buy_qty = max(1, 12 - k) if k % 2 else 18
        out.append(snapshot(at, low, round(price * 1.05), round(price * (0.7 if k % 2 else 0.85)),
                            max(2, 14 - k), sell_qty, 3 + (k % 3), buy_qty, 1, 1))
    return out


def month_of_snapshots(seed, end, price):
    rng = random.Random(seed)
    out = []
    at = end - timedelta(days=29, hours=23)
    while at < end - timedelta(hours=2):
        busy = 1.0 + 0.6 * (18 <= at.hour <= 23)
        out.append(snapshot(at, round(price * rng.uniform(0.9, 1.05)), round(price * 1.1),
                            round(price * 0.8), int(12 * busy), int(30 * busy), int(5 * busy),
                            int(9 * busy), 3, 7))
        at += timedelta(hours=7, minutes=13)
    return out


def hourly_history(seed, end, price, days=30):
    rng = random.Random(seed)
    rows = []
    start = (end - timedelta(days=days)).replace(minute=0, second=0, microsecond=0)
    at = start
    while at < end - timedelta(hours=3):
        if rng.random() < 0.55:
            vol = 1 + rng.randrange(6) + (4 if 19 <= at.hour <= 22 else 0)
            med = round(price * rng.uniform(0.9, 1.1))
            rows.append({"bucketAt": iso(at), "volume": float(vol), "minPrice": med - 2.0,
                         "maxPrice": med + 3.0, "openPrice": float(med), "closedPrice": float(med),
                         "avgPrice": float(med), "waPrice": float(med), "median": float(med)})
        at += timedelta(hours=1)
    return rows


def details(item_key, name, slug, tags, **extra):
    base = {"itemKey": item_key, "name": name, "slug": slug, "tags": tags, "polarities": [],
            "parentNames": [], "abilityNames": [], "attackNames": [], "statHighlights": []}
    base.update(extra)
    return base


def item_key(slug):
    return db.execute("SELECT item_key FROM statistics_cache WHERE slug=? LIMIT 1", (slug,)).fetchone()[0]


def case(name, slug, variant, now, *, seller_mode="ingame", variants=None, orders=None,
         history=None, hourly=None, item=None, set_components=None, drop_sources=None,
         decoy_rank=None, omit_rank_for_base=False, stats_variant=None):
    stats_variant = stats_variant or variant
    variants = variants or [(variant, None if variant == "base" else int(variant.split(":")[1]))]
    data = {
        "case": name,
        "now": now,
        "itemKey": item_key(slug),
        "slug": slug,
        "variantKey": variant,
        "sellerMode": seller_mode,
        "statsFetchedAt": fetched_at(slug, stats_variant),
        "statistics": statistics_body(slug, variants, decoy_rank, omit_rank_for_base),
        "orders": orders,
        "capturedAt": now if orders is not None else None,
        "snapshotHistory": history or [],
        "hourlyHistory": hourly or [],
        "itemDetails": item,
        "setComponents": set_components,
        "dropSources": drop_sources or [],
    }
    os.makedirs(os.path.join(OUT, name), exist_ok=True)
    with open(os.path.join(OUT, name, "input.json"), "w") as fh:
        json.dump(data, fh, separators=(",", ":"))
        fh.write("\n")


DEC = "2026-12-11T21:00:00Z"
dec = parse(DEC)
SEP = "2026-09-19T12:30:00Z"
sep = parse(SEP)

p = latest_price("primed_cryo_rounds")
case("deep_mod", "primed_cryo_rounds", "base", DEC, orders=orders_body(1, p),
     history=steady_history(1, dec, p), decoy_rank=10,
     item=details(item_key("primed_cryo_rounds"), "Primed Cryo Rounds", "primed_cryo_rounds",
                  ["mod", "legendary", "primed"], maxRank=10, releaseDate="2016-11-24"))

p = latest_price("mutalist_nav_coordinates")
case("thin_item", "mutalist_nav_coordinates", "base", DEC, orders=orders_body(2, p, sellers=2, buyers=0),
     history=steady_history(2, dec, p, count=3, step_hours=5), omit_rank_for_base=True,
     item=details(item_key("mutalist_nav_coordinates"), "Mutalist Alad V Nav Coordinate",
                  "mutalist_nav_coordinates", ["key"]))

p0 = latest_price("arcane_hot_shot", "rank:0")
case("arcane_rank0", "arcane_hot_shot", "rank:0", SEP, variants=[("rank:0", 0), ("rank:5", 5)],
     orders=orders_body(3, p0, rank=0), history=steady_history(3, sep, p0),
     item=details(item_key("arcane_hot_shot"), "Arcane Hot Shot", "arcane_hot_shot",
                  ["arcane_enhancement"], maxRank=5, releaseDate="2025-03-19"))

p5 = latest_price("arcane_hot_shot", "rank:5")
case("arcane_rank5_online", "arcane_hot_shot", "rank:5", SEP, seller_mode="ingame-online",
     variants=[("rank:0", 0), ("rank:5", 5)], orders=orders_body(4, p5, rank=5),
     history=steady_history(4, sep, p5),
     item=details(item_key("arcane_hot_shot"), "Arcane Hot Shot", "arcane_hot_shot",
                  ["arcane_enhancement"], maxRank=5, releaseDate="2025-03-19"))

p = latest_price("wisp_prime_set")
part_key = item_key("wisp_prime_systems_blueprint")
case("prime_set", "wisp_prime_set", "base", SEP, orders=orders_body(5, p), history=steady_history(5, sep, p),
     item=details(item_key("wisp_prime_set"), "Wisp Prime Set", "wisp_prime_set", ["prime", "set", "warframe"],
                  prime=True, vaulted=False, releaseDate="2023-08-01"),
     set_components=[
         {"componentItemKey": "64c2aa1566456704eba6ba3c", "componentSlug": "wisp_prime_blueprint",
          "componentName": "Wisp Prime Blueprint", "quantityInSet": 1, "statistics": None},
         {"componentItemKey": None, "componentSlug": "wisp_prime_chassis_blueprint",
          "componentName": "Wisp Prime Chassis Blueprint", "quantityInSet": 1, "statistics": None},
         {"componentItemKey": part_key, "componentSlug": "wisp_prime_systems_blueprint",
          "componentName": "Wisp Prime Systems Blueprint", "quantityInSet": 1,
          "statsFetchedAt": fetched_at("wisp_prime_systems_blueprint"),
          "statistics": statistics_body("wisp_prime_systems_blueprint", [("base", None)])},
     ])

p = latest_price("wisp_prime_systems_blueprint")
case("vaulted_part", "wisp_prime_systems_blueprint", "base", SEP, orders=orders_body(6, p),
     history=steady_history(6, sep, p, count=8),
     item=details(part_key, "Wisp Prime Systems Blueprint", "wisp_prime_systems_blueprint",
                  ["prime", "component", "blueprint"], prime=True, vaulted=True, ducats=45),
     drop_sources=[
         {"location": "Lith W3 Relic", "chance": 11.0, "rarity": "Uncommon", "sourceType": "relic"},
         {"location": "Axi B4 Relic", "chance": 2.0, "rarity": "Rare", "sourceType": "relic"},
     ])

p = latest_price("tempo_royale")
case("manipulated_book", "tempo_royale", "base", DEC, orders=orders_body(7, p * 0.6, sellers=6, buyers=3, wall=True),
     history=manipulated_history(dec, p),
     item=details(item_key("tempo_royale"), "Tempo Royale", "tempo_royale", ["mod", "rare"], maxRank=5))

p = latest_price("opticor_vandal")
case("new_item", "opticor_vandal", "base", DEC, orders=orders_body(8, p), history=steady_history(8, dec, p, count=6),
     item=details(item_key("opticor_vandal"), "Opticor Vandal", "opticor_vandal", ["weapon"],
                  releaseDate="2026-12-01"))

p = latest_price("dera_vandal_receiver")
case("stale_stats", "dera_vandal_receiver", "base", DEC, orders=orders_body(9, p),
     history=steady_history(9, dec, p, count=4, step_hours=30),
     item=details(item_key("dera_vandal_receiver"), "Dera Vandal Receiver", "dera_vandal_receiver",
                  ["component"]))

p = latest_price("crash_course")
case("cached_build", "crash_course", "base", DEC, orders=None, history=steady_history(10, dec, p, count=9),
     item=details(item_key("crash_course"), "Crash Course", "crash_course", ["mod"]))

p = latest_price("sheev_hilt")
case("empty_book", "sheev_hilt", "base", SEP, orders=orders_body(11, p, all_hidden=True),
     item=details(item_key("sheev_hilt"), "Sheev Hilt", "sheev_hilt", ["component"]))

p = latest_price("primed_ravage")
case("history_merge", "primed_ravage", "base", DEC, orders=orders_body(12, p), history=steady_history(12, dec, p),
     hourly=hourly_history(12, dec, p),
     item=details(item_key("primed_ravage"), "Primed Ravage", "primed_ravage", ["mod", "primed"]))

p = latest_price("scattering_inferno")
case("time_of_day", "scattering_inferno", "base", DEC, orders=orders_body(13, p),
     history=month_of_snapshots(13, dec, p), hourly=hourly_history(13, dec, p, days=28),
     item=details(item_key("scattering_inferno"), "Scattering Inferno", "scattering_inferno", ["mod"]))
p = latest_price("wisp_prime_set")
case("buy_setup", "wisp_prime_set", "base", SEP,
     orders=orders_body(14, p, sellers=10, buyers=14, sell_start=0.94, buy_start=0.9, buy_qty=8, status_mix=False),
     history=steady_history(14, sep, p * 0.8, count=12),
     item=details(item_key("wisp_prime_set"), "Wisp Prime Set", "wisp_prime_set", ["prime", "set", "warframe"],
                  prime=True, vaulted=False, releaseDate="2023-08-01"),
     set_components=[])

# First looks: no snapshot but the one just taken, so the tape is the hourly rows alone.
# 48 tape hours and buy_setup's book: Buy.
p = latest_price("wisp_prime_set")
case("first_look_buy", "wisp_prime_set", "base", SEP,
     orders=orders_body(14, p, sellers=10, buyers=14, sell_start=0.94, buy_start=0.9, buy_qty=8, status_mix=False),
     item=details(item_key("wisp_prime_set"), "Wisp Prime Set", "wisp_prime_set", ["prime", "set", "warframe"],
                  prime=True, vaulted=False, releaseDate="2023-08-01"),
     set_components=[])

# arcane_rank5_online's book without its snapshots: Hold.
p5 = latest_price("arcane_hot_shot", "rank:5")
case("first_look_hold", "arcane_hot_shot", "rank:5", SEP, seller_mode="ingame-online",
     variants=[("rank:0", 0), ("rank:5", 5)], orders=orders_body(4, p5, rank=5),
     item=details(item_key("arcane_hot_shot"), "Arcane Hot Shot", "arcane_hot_shot",
                  ["arcane_enhancement"], maxRank=5, releaseDate="2025-03-19"))

# 10 tape hours (24 with trades): Hold, at medium confidence.
p = latest_price("crash_course")
case("first_look_medium", "crash_course", "base", DEC,
     orders=orders_body(15, p, sellers=10, buyers=14, sell_start=0.5, buy_start=0.8, buy_qty=8, status_mix=False),
     item=details(item_key("crash_course"), "Crash Course", "crash_course", ["mod"]))

# Sellers listed in all 48 hours and buyers in 47, but only 7 tape hours: still low.
p = latest_price("opticor_vandal")
case("first_look_quiet", "opticor_vandal", "base", DEC,
     orders=orders_body(16, p, sellers=10, buyers=14, sell_start=0.7, buy_start=0.66, buy_qty=8, status_mix=False),
     item=details(item_key("opticor_vandal"), "Opticor Vandal", "opticor_vandal", ["weapon"],
                  releaseDate="2018-01-01"))
print("ok")
