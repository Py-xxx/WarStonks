// Typings for @warstonks/bot-kit. Request and response shapes are the app's (camelCase); the
// response types live in the app's `src/types.ts`. Requests are documented in
// crates/warstonks-core-wasm/src/lib.rs.

type Json = Record<string, unknown>;

export declare const CORE_VERSION: string;
export declare function versions(): { core: string; analyticsCacheVersion: number; actionRuleVersion: number };
export declare function parseOrders(
  body: string | Json,
  variantKey: string,
  sellerMode: 'ingame' | 'ingame-online',
  capturedAt: string,
): { snapshot: Json; sellOrders: Json[]; buyOrders: Json[] };
export declare function statisticsRows(
  body: string | Json,
  variantKey: string,
): { '48hours'?: Json[]; '90days'?: Json[] };
export declare function analyzeItem(request: Json): { analytics: Json; analysis: Json };
export declare function itemAnalytics(request: Json): Json;
export declare function priceModel(request: Json): Json | null;
export declare function setEntry(request: Json): Json;
export declare function relicEntry(request: Json): Json | null;
export declare function opportunitiesBoard(request: Json): Json[];
export declare function tierHistoryRows(request: Json): Json[];
export declare function pickFinest(request: Json): Json[];
export declare const shared: typeof import('./shared');
export declare const theme: Record<string, string>;
export declare function color(value: string): string;
export declare function selfCheck(): { ok: boolean; differences: string[] };
