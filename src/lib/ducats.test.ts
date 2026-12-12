import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  buildBuyDucatRows,
  buildOwnedDucatGroups,
  buildRelicDucatRows,
  completeSetCount,
  depthFactor,
  ducatBand,
  netOfTrade,
  ownedDucatTotals,
  setBuild,
  setShareEach,
  type OwnedDucatGroup,
} from './ducats.ts';
import type { DucatBoard, DucatBoardPart, DucatBoardSet } from '../types/index.ts';

function part(overrides: Partial<DucatBoardPart> & { itemKey: string }): DucatBoardPart {
  return {
    slug: overrides.itemKey,
    name: overrides.itemKey,
    imagePath: null,
    quantityInSet: 1,
    ducats: 45,
    buyPrice: null,
    sellPrice: null,
    livePrice: false,
    tradesPerDay: 6,
    owned: 0,
    relicCopies: null,
    ...overrides,
  };
}

type Owned<K extends string> = Partial<Record<K, number>>;

/** The handoff's own example: a 60p set whose parts sum to 40p, chassis 3p for 45 ducats. */
function frameSet(owned: Owned<'bp' | 'chassis' | 'neuro' | 'systems'> = {}): DucatBoardSet {
  return {
    itemKey: 'frame-set',
    slug: 'frame_prime_set',
    name: 'Frame Prime Set',
    imagePath: null,
    buyPrice: 55,
    sellPrice: 60,
    livePrice: false,
    tradesPerDay: 6,
    parts: [
      part({ itemKey: 'bp', ducats: 100, buyPrice: 28, sellPrice: 30, owned: owned.bp ?? 0 }),
      part({ itemKey: 'chassis', ducats: 45, buyPrice: 3, sellPrice: 3, owned: owned.chassis ?? 0 }),
      part({ itemKey: 'neuro', ducats: 45, buyPrice: 4, sellPrice: 4, owned: owned.neuro ?? 0 }),
      part({ itemKey: 'systems', ducats: 15, buyPrice: 3, sellPrice: 3, owned: owned.systems ?? 0 }),
    ],
  };
}

/** Braton Prime at the board of 2026-12-11: the set sells for 8p, its parts for 18p loose. */
function bratonSet(owned: Owned<'barrel' | 'bp' | 'receiver' | 'stock'> = {}): DucatBoardSet {
  return {
    itemKey: 'braton-set',
    slug: 'braton_prime_set',
    name: 'Braton Prime Set',
    imagePath: null,
    buyPrice: 5,
    sellPrice: 8,
    livePrice: false,
    tradesPerDay: 62,
    parts: [
      part({ itemKey: 'barrel', ducats: 15, buyPrice: 3, sellPrice: 5, owned: owned.barrel ?? 0 }),
      part({ itemKey: 'braton-bp', ducats: 25, buyPrice: 2, sellPrice: 4, owned: owned.bp ?? 0 }),
      part({ itemKey: 'receiver', ducats: 45, buyPrice: 3, sellPrice: 5, owned: owned.receiver ?? 0 }),
      part({ itemKey: 'stock', ducats: 25, buyPrice: 2, sellPrice: 4, owned: owned.stock ?? 0 }),
    ],
  };
}

/** Wisp Prime at the board of 2026-12-11: a 77p set with two cheap parts. */
function wispSet(
  owned: Owned<'bp' | 'chassis' | 'neuro' | 'systems'> = {},
  relics: Owned<'bp' | 'chassis' | 'neuro' | 'systems'> = {},
  itemKey = 'wisp-set',
): DucatBoardSet {
  const member = (key: 'bp' | 'chassis' | 'neuro' | 'systems', ducats: number, buy: number, sell: number) =>
    part({
      itemKey: `${itemKey}:${key}`,
      name: key,
      ducats,
      buyPrice: buy,
      sellPrice: sell,
      owned: owned[key] ?? 0,
      relicCopies: relics[key] ?? null,
    });
  return {
    itemKey,
    slug: 'wisp_prime_set',
    name: 'Wisp Prime Set',
    imagePath: null,
    buyPrice: 67,
    sellPrice: 77,
    livePrice: false,
    tradesPerDay: 40,
    parts: [
      member('bp', 100, 32, 39),
      member('chassis', 65, 17, 20),
      member('neuro', 45, 4, 7),
      member('systems', 15, 4, 7),
    ],
  };
}

function board(...sets: DucatBoardSet[]): DucatBoard {
  return { computedAt: '2026-12-11T00:00:00Z', sets, relics: null };
}

function onlyGroup(set: DucatBoardSet): OwnedDucatGroup {
  const groups = buildOwnedDucatGroups(board(set));
  assert.equal(groups.length, 1);
  return groups[0];
}

function lineOf(group: OwnedDucatGroup, itemKey: string, reason?: string) {
  return group.lines.find(
    (line) => line.part?.itemKey === itemKey && (reason === undefined || line.keepReason === reason),
  );
}

const close = (actual: number | null | undefined, expected: number) =>
  assert.ok(actual != null && Math.abs(actual - expected) < 1e-6, `${actual} ≠ ${expected}`);

// ── Shared ──────────────────────────────────────────────────────────────────────────────────

test('bands split at 8 and 5 ducats per plat', () => {
  assert.equal(ducatBand(12), 'good');
  assert.equal(ducatBand(8), 'good');
  assert.equal(ducatBand(6.5), 'fair');
  assert.equal(ducatBand(5), 'fair');
  assert.equal(ducatBand(4.9), 'poor');
  assert.equal(ducatBand(null), null);
});

test('a sale nets its price less a 3p trade, never under 1p', () => {
  assert.equal(netOfTrade(10), 7);
  assert.equal(netOfTrade(4), 1);
  assert.equal(netOfTrade(2), 1);
});

test('complete sets are limited by the scarcest part, quantity-weighted', () => {
  assert.equal(completeSetCount(frameSet({ bp: 2, chassis: 5, neuro: 2, systems: 1 })), 1);
  assert.equal(completeSetCount(frameSet({ chassis: 5 })), 0);
  const blades = frameSet({ bp: 1, chassis: 3, neuro: 1, systems: 1 });
  blades.parts[1].quantityInSet = 2;
  assert.equal(completeSetCount(blades), 1);
});

test('set share spreads the set price across parts by buy cost', () => {
  const set = frameSet();
  // buy costs 28 + 3 + 4 + 3 = 38; chassis share 60 × 3 / 38
  close(setShareEach(set, set.parts[1]), (60 * 3) / 38);
});

test('set share is unknown when any part is unpriced', () => {
  const set = frameSet();
  set.parts[2] = { ...set.parts[2], buyPrice: null, sellPrice: null };
  assert.equal(setShareEach(set, set.parts[1]), null);
});

// ── Owned: whole sets ───────────────────────────────────────────────────────────────────────

test('a full set that sells better whole becomes one line, and its copies are not offered alone', () => {
  // Set nets 57p in one trade; loose, the parts net 27 + 1 + 1 + 1 = 30p.
  const group = onlyGroup(frameSet({ bp: 1, chassis: 4, neuro: 1, systems: 1 }));
  const whole = group.lines[0];
  assert.equal(whole.kind, 'wholeSet');
  assert.equal(whole.quantity, 1);
  assert.equal(whole.ducatsEach, 205);
  assert.equal(whole.valueEach, 57);
  assert.equal(whole.action, 'keep');
  assert.equal(whole.keepReason, 'sellsAsSet');
  // Only the three chassis beyond the set are offered, at their set share net of the trade.
  const parts = group.lines.filter((line) => line.kind === 'part');
  assert.equal(parts.length, 1);
  assert.equal(parts[0].part?.itemKey, 'chassis');
  assert.equal(parts[0].quantity, 3);
  assert.equal(parts[0].basis, 'setShare');
  close(parts[0].valueEach, (60 * 3) / 38 - 3);
  assert.equal(parts[0].action, 'ducat');
  assert.equal(group.ducats, 135);
});

test('a full set that sells for less than its parts after trade costs splits into its parts', () => {
  // Braton: set nets 5p, parts net 2 + 1 + 2 + 1 = 6p. All seven copies are spares.
  const group = onlyGroup(bratonSet({ barrel: 1, bp: 1, receiver: 4, stock: 1 }));
  assert.ok(group.lines.every((line) => line.kind === 'part' && line.action === 'ducat'));
  assert.equal(lineOf(group, 'receiver')?.quantity, 4);
  close(lineOf(group, 'receiver')?.ratio, 22.5);
  close(lineOf(group, 'barrel')?.ratio, 7.5);
  assert.equal(group.ducats, 245);
  assert.equal(group.plat, 12);
  assert.equal(group.band, 'good');
  assert.equal(group.buildProgress, null);
});

test('a full expensive set is kept whole', () => {
  const group = onlyGroup(wispSet({ bp: 1, chassis: 1, neuro: 1, systems: 1 }));
  assert.equal(group.lines.length, 1);
  assert.equal(group.lines[0].kind, 'wholeSet');
  close(group.lines[0].ratio, 225 / 74);
  assert.equal(group.lines[0].keepReason, 'sellsAsSet');
  assert.equal(group.offers, false);
  assert.equal(group.band, 'poor');
});

// ── Owned: a set you're building ────────────────────────────────────────────────────────────

test('a set half done by value keeps its parts when your relics will not replace them', () => {
  // Missing the 32p blueprint: 35p to finish, under half of 77p.
  const set = wispSet({ chassis: 1, neuro: 1, systems: 1 });
  const build = setBuild(set, 0);
  assert.equal(build?.finishCost, 35);
  assert.equal(build?.building, true);
  const group = onlyGroup(set);
  assert.ok(group.lines.every((line) => line.action === 'keep' && line.keepReason === 'building'));
  close(group.buildProgress, 1 - 35 / 77);
  assert.equal(group.offers, false);
  assert.equal(group.ratio, null);
});

test('a part your relics are expected to drop again is not kept for the build', () => {
  const group = onlyGroup(wispSet({ chassis: 1, neuro: 1, systems: 1 }, { neuro: 1.2, systems: 0.9 }));
  const neuro = lineOf(group, 'wisp-set:neuro');
  assert.equal(neuro?.action, 'ducat');
  close(neuro?.ratio, 45 / 4);
  assert.equal(lineOf(group, 'wisp-set:systems')?.keepReason, 'building');
  assert.equal(lineOf(group, 'wisp-set:chassis')?.keepReason, 'building');
  assert.equal(group.offers, true);
});

test('only a set’s worth of copies is kept; extra copies are spares', () => {
  const group = onlyGroup(wispSet({ chassis: 1, neuro: 3, systems: 1 }));
  assert.equal(lineOf(group, 'wisp-set:neuro', 'building')?.quantity, 1);
  const spare = group.lines.find((line) => line.part?.itemKey === 'wisp-set:neuro' && line.action === 'ducat');
  assert.equal(spare?.quantity, 2);
});

test('a set less than half done is not protected', () => {
  // Missing blueprint and chassis: 55p to finish, over half of 77p.
  const group = onlyGroup(wispSet({ neuro: 1, systems: 1 }));
  assert.equal(group.buildProgress, null);
  close(lineOf(group, 'wisp-set:neuro')?.ratio, 45 / 4);
  assert.equal(lineOf(group, 'wisp-set:neuro')?.action, 'ducat');
  assert.equal(lineOf(group, 'wisp-set:systems')?.keepReason, 'worthMore');
});

test('parts are not kept for a set that sells for less than they do', () => {
  // Missing only the 3p systems (6p to finish, under half of 30p), but the finished set nets 27p
  // less 6p = 21p, against 29p for the held parts sold loose.
  const set = frameSet({ bp: 1, chassis: 1, neuro: 1 });
  set.sellPrice = 30;
  assert.equal(setBuild(set, 0)?.building, false);
  const group = onlyGroup(set);
  assert.equal(group.buildProgress, null);
  assert.ok(group.lines.every((line) => line.keepReason !== 'building'));
});

// ── Owned: spares, ordering, totals ─────────────────────────────────────────────────────────

test('a lone part is never valued below its own sell price', () => {
  const set = frameSet({ bp: 1 });
  set.sellPrice = 20; // set trades below its blueprint: the share reading is lower
  const [line] = onlyGroup(set).lines;
  assert.equal(line.basis, 'alone');
  assert.equal(line.valueEach, 27);
});

test('unpriced copies sit last in their set and carry no band', () => {
  const set = frameSet({ chassis: 1, systems: 1 });
  set.sellPrice = null;
  set.parts[3] = { ...set.parts[3], sellPrice: null, buyPrice: null };
  const group = onlyGroup(set);
  const last = group.lines[group.lines.length - 1];
  assert.equal(last.part?.itemKey, 'systems');
  assert.equal(last.action, 'unpriced');
  assert.equal(last.band, null);
});

test('sets that offer something rank first by ratio, then kept sets, then sets with no ratio', () => {
  const rhino: DucatBoardSet = {
    ...frameSet(),
    itemKey: 'rhino-set',
    name: 'Rhino Prime Set',
    sellPrice: null,
    parts: [part({ itemKey: 'rhino-chassis', ducats: 65, sellPrice: 10, owned: 2 })],
  };
  const groups = buildOwnedDucatGroups(
    board(
      wispSet({ chassis: 1, neuro: 1, systems: 1 }, {}, 'wisp-building'),
      wispSet({ bp: 1, chassis: 1, neuro: 1, systems: 1 }, {}, 'wisp-full'),
      rhino,
      bratonSet({ barrel: 1, bp: 1, receiver: 4, stock: 1 }),
    ),
  );
  assert.deepEqual(
    groups.map((group) => group.key),
    ['braton-set', 'rhino-set', 'wisp-full', 'wisp-building'],
  );
});

test('a part listed in two sets lands once, in the set that sells for more', () => {
  const shared = part({ itemKey: 'shared', sellPrice: 5, owned: 1 });
  const cheap: DucatBoardSet = { ...frameSet(), itemKey: 'cheap', sellPrice: 10, parts: [shared] };
  const dear: DucatBoardSet = { ...frameSet(), itemKey: 'dear', sellPrice: 90, parts: [shared] };
  const groups = buildOwnedDucatGroups(board(cheap, dear));
  assert.deepEqual(
    groups.map((group) => group.key),
    ['dear'],
  );
});

test('totals count only the copies worth ducating, by quantity', () => {
  const groups = buildOwnedDucatGroups(
    board(bratonSet({ barrel: 1, bp: 1, receiver: 4, stock: 1 }), wispSet({ bp: 1, chassis: 1, neuro: 1, systems: 1 })),
  );
  assert.deepEqual(ownedDucatTotals(groups), { ducats: 245, plat: 12 });
});

// ── Buy ─────────────────────────────────────────────────────────────────────────────────────

test('depth scales from 0.6 with no trades to 1 at six a day', () => {
  assert.equal(depthFactor(null), 0.6);
  assert.equal(depthFactor(0), 0.6);
  assert.equal(depthFactor(3), 0.8);
  assert.equal(depthFactor(40), 1);
});

test('a bigger trade at the same price per ducat ranks first: Braton set over Akbronco Link', () => {
  const link = part({ itemKey: 'akbronco-link', ducats: 45, buyPrice: 2, tradesPerDay: 18 });
  const akbronco: DucatBoardSet = { ...frameSet(), itemKey: 'akbronco-set', buyPrice: null, parts: [link] };
  const rows = buildBuyDucatRows(board(bratonSet(), akbronco));
  const braton = rows.find((row) => row.key === 'set:braton-set');
  const linkRow = rows.find((row) => row.key === 'part:akbronco-link');
  close(braton?.ratio, 110 / 8);
  close(linkRow?.ratio, 45 / 5);
  close(linkRow?.plainRatio, 22.5);
  assert.ok(rows.indexOf(braton!) < rows.indexOf(linkRow!));
});

test('a set takes one trade per six items', () => {
  const big: DucatBoardSet = {
    ...frameSet(),
    itemKey: 'big-set',
    buyPrice: 10,
    parts: [part({ itemKey: 'a', ducats: 45, quantityInSet: 4 }), part({ itemKey: 'b', ducats: 45, quantityInSet: 3 })],
  };
  const row = buildBuyDucatRows(board(big)).find((r) => r.key === 'set:big-set');
  assert.equal(row?.trades, 2);
  close(row?.ratio, 315 / 16);
});

test('a part nobody trades ranks below an equally priced liquid one, but keeps its colour', () => {
  const liquid = part({ itemKey: 'liquid', ducats: 45, buyPrice: 3, tradesPerDay: 10 });
  const thin = part({ itemKey: 'thin', ducats: 45, buyPrice: 3, tradesPerDay: 0 });
  const set: DucatBoardSet = { ...frameSet(), buyPrice: null, parts: [thin, liquid] };
  const rows = buildBuyDucatRows(board(set));
  assert.deepEqual(
    rows.map((row) => row.itemKey),
    ['liquid', 'thin'],
  );
  // 45 ÷ (3 + 3) = 7.5 on both
  assert.equal(rows[0].band, 'fair');
  assert.equal(rows[1].band, 'fair');
});

test('parts shared by two sets appear once in the buy list', () => {
  const shared = part({ itemKey: 'shared', buyPrice: 3 });
  const a: DucatBoardSet = { ...frameSet(), itemKey: 'a', buyPrice: null, parts: [shared] };
  const b: DucatBoardSet = { ...frameSet(), itemKey: 'b', buyPrice: null, parts: [shared] };
  assert.equal(buildBuyDucatRows(board(a, b)).length, 1);
});

// ── Relics ──────────────────────────────────────────────────────────────────────────────────

test('relics: ducats per run count drop chance, and only drops worth ducating', () => {
  const relics: DucatBoard['relics'] = [
    {
      slug: 'lith_a1_relic',
      name: 'Lith A1',
      refinements: [
        {
          refinement: 'intact',
          count: 17,
          rewards: [
            { slug: 'receiver', chance: 25.33 }, // Braton receiver: 45 ducats for ~2p net
            { slug: 'wisp-set:bp', chance: 2 }, // 100 ducats, but sells for 39p: you would sell it
            { slug: 'forma_blueprint', chance: 25.33 }, // Baro does not take it
          ],
        },
        {
          refinement: 'radiant',
          count: 1,
          rewards: [
            { slug: 'receiver', chance: 16.67 },
            { slug: 'wisp-set:bp', chance: 10 },
          ],
        },
      ],
    },
    {
      slug: 'meso_b2_relic',
      name: 'Meso B2',
      refinements: [{ refinement: 'intact', count: 3, rewards: [{ slug: 'wisp-set:neuro', chance: 11 }] }],
    },
    {
      slug: 'neo_c3_relic',
      name: 'Neo C3',
      refinements: [{ refinement: 'intact', count: 5, rewards: [{ slug: 'wisp-set:bp', chance: 25.33 }] }],
    },
  ];
  const rows = buildRelicDucatRows({ ...board(bratonSet(), wispSet()), relics });
  assert.deepEqual(
    rows.map((row) => [row.key, row.count, row.ducatsPerRun]),
    [
      ['lith_a1_relic:intact', 17, 11.4], // 25.33% × 45
      ['lith_a1_relic:radiant', 1, 7.5], // 16.67% × 45; the 10% Wisp blueprint adds nothing
      ['meso_b2_relic:intact', 3, 5], // 11% × 45
    ],
  );
});

test('relics: none until the relic inventory has synced', () => {
  assert.deepEqual(buildRelicDucatRows(board(bratonSet())), []);
});
