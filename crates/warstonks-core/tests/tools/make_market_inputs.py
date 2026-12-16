"""Builds the warstonks-core §2.2 fixtures: set flips, relic ROI, the opportunities board.

Daily history: real relics.run closed rows from the Mac's cached market_observatory.sqlite (to
9 Dec 2026). Statistics: rebuilt WFM bodies, as make_inputs.py does. Set parts and relic rewards:
the item catalog (item_catalog_v2.sqlite). Extra board cards: hand-built. No network.

usage: make_market_inputs.py MO.sqlite CATALOG.sqlite OUT_DIR SETS RELICS
"""
import json, os, sqlite3, sys

MO, CAT, OUT_DIR = sys.argv[1], sys.argv[2], sys.argv[3]
SETS = [s for s in sys.argv[4].split(",") if s]
RELICS = [r for r in sys.argv[5].split(",") if r]
mo = sqlite3.connect(MO)
cat = sqlite3.connect(CAT)
NOW = "2026-12-10T12:00:00Z"
HISTORY_FROM = "2026-09-01"

sys.argv = [sys.argv[0], MO, "/dev/null"]
src = open(os.path.join(os.path.dirname(__file__), "make_inputs.py")).read()
exec(src.split("DEC = ")[0])  # helpers only: statistics_body, fetched_at, item_key, ...
OUT = OUT_DIR

HFIELDS = ["day", "volume", "min_price", "max_price", "open_price", "closed_price", "avg_price",
           "wa_price", "median", "moving_avg", "donch_top", "donch_bot"]


def item(key):
    row = cat.execute("SELECT item_key, slug, name_en, preferred_image FROM items WHERE item_key=?", (key,)).fetchone()
    return {"itemKey": row[0], "slug": row[1], "name": row[2], "imagePath": row[3]}


def by_slug(slug):
    return item(cat.execute("SELECT item_key FROM items WHERE slug=?", (slug,)).fetchone()[0])


def history_rows(key):
    return [list(r) for r in mo.execute(
        f"SELECT {', '.join(HFIELDS)} FROM price_history_daily WHERE item_key=? AND variant_key='base' "
        "AND order_type='closed' AND day>=? ORDER BY day", (key, HISTORY_FROM))]


data = {"case": "market", "now": NOW, "statistics": {}, "history": {}, "models": {}, "sets": [],
        "relics": [], "catalog": {"slugToItemKey": {}, "images": {}}}


def price_with(key, source):
    if source == "statistics":
        slug = item(key)["slug"]
        data["statistics"][key] = {"slug": slug, "fetchedAt": fetched_at(slug),
                                   "body": statistics_body(slug, [("base", None)])}
    elif source == "history":
        data["history"][key] = history_rows(key)
    data["models"][key] = source


def add_set(slug, *, missing_part=None, statistics=()):
    root = by_slug(slug)
    parts = cat.execute("SELECT part_key, quantity_in_set FROM set_parts WHERE set_key=? ORDER BY part_key",
                        (root["itemKey"],)).fetchall()
    price_with(root["itemKey"], "statistics" if slug in statistics else "history")
    components = []
    for part_key, quantity in parts:
        part = item(part_key)
        if part["slug"] == missing_part:
            pass  # no price model: a part the scanner has no statistics for
        else:
            price_with(part_key, "statistics" if part["slug"] in statistics else "history")
        components.append({"componentItemKey": part_key, "componentSlug": part["slug"],
                           "componentName": part["name"], "componentImagePath": part["imagePath"],
                           "quantityInSet": quantity})
    data["sets"].append({"root": root, "components": components})


def add_relic(slug, *, vaulted, unpriced=()):
    root = by_slug(slug)
    root["vaulted"] = vaulted
    variants = cat.execute("SELECT refinement, raw_json FROM wfstat_relic_variants WHERE item_key=? "
                           "ORDER BY refinement", (root["itemKey"],)).fetchall()
    for _, raw in variants:
        for reward in json.loads(raw).get("rewards", []):
            reward_slug = ((reward.get("item") or {}).get("warframeMarket") or {}).get("urlName")
            if not reward_slug:
                continue
            row = cat.execute("SELECT item_key, preferred_image FROM items WHERE slug=?", (reward_slug,)).fetchone()
            if row is None:
                continue
            data["catalog"]["slugToItemKey"][reward_slug] = row[0]
            data["catalog"]["images"][reward_slug] = row[1]
            if reward_slug not in unpriced:
                price_with(row[0], "history")
    data["relics"].append({"root": root, "variants": [list(v) for v in variants]})


for spec in SETS:
    name, _, extra = spec.partition(":")
    if extra.startswith("missing="):
        add_set(name, missing_part=extra[len("missing="):])
    elif extra == "statistics":
        add_set(name, statistics={"wisp_prime_set", "wisp_prime_systems_blueprint"})
    else:
        add_set(name)
for spec in RELICS:
    name, _, extra = spec.partition(":")
    add_relic(name, vaulted=extra.startswith("vaulted"),
              unpriced=tuple(extra.split("unpriced=")[1:]))


def card(id_, category, score, confidence, set_slug, action_slug):
    return {"id": id_, "subjectKey": id_.split(":", 1)[1], "category": category,
            "titleKey": f"opp.{category}Title", "titleParams": {"name": id_}, "subtitleKey": None,
            "subtitleParams": {}, "setSlug": set_slug, "imagePath": None, "estValue": int(score),
            "cost": 0, "valueBasis": "profit", "pricedAt": None, "confidence": confidence,
            "confidenceLabel": "High" if confidence >= 0.75 else "Medium", "urgency": "persistent",
            "reasons": [{"icon": "math", "textKey": "opp.reasonTest", "textParams": {}, "source": "market"}],
            "actions": [{"kind": "sellPart", "labelKey": "opp.actionSell", "labelParams": {},
                         "itemSlug": action_slug, "itemName": action_slug, "price": 50}],
            "score": score}


data["extraOpportunities"] = [
    card("set-complete:mesa_prime_set", "complete", 140.0, 0.8, "mesa_prime_set", "mesa_prime_neuroptics_blueprint"),
    card("set-complete:gara_prime_set", "complete", 120.0, 0.78, "gara_prime_set", "gara_prime_chassis_blueprint"),
    card("sell-holding:primed_ravage", "sell", 95.0, 0.9, None, "primed_ravage"),
    card("sell-holding:tempo_royale", "sell", 70.0, 0.6, None, "tempo_royale"),
    card("reprice:sheev_hilt", "reprice", 40.0, 0.5, None, "sheev_hilt"),
]
data["newSlugs"] = ["gara_prime_chassis_blueprint", SETS[0].split(":")[0]]

os.makedirs(os.path.join(OUT, "market"), exist_ok=True)
with open(os.path.join(OUT, "market", "input.json"), "w") as fh:
    json.dump(data, fh, separators=(",", ":"))
    fh.write("\n")
print("sets", len(data["sets"]), "relics", len(data["relics"]), "history items", len(data["history"]),
      "statistics items", len(data["statistics"]))
