// Loid's arcane pack art, keyed by the pack ids in `src-tauri/src/arcane_packs.rs`.
//
// The game's own pictures, from the Warframe wiki (512 px). Jade Shadows has none there yet: its
// picture is a stand-in made from Arcane Sculptor's art, to replace once the real one is published.

import cavia from './cavia.webp';
import duviri from './duviri.webp';
import eidolon from './eidolon.webp';
import holdfasts from './holdfasts.webp';
import hollvania from './hollvania.webp';
import jadeShadows from './jade-shadows.webp';
import necralisk from './necralisk.webp';
import ostron from './ostron.webp';
import solaris from './solaris.webp';
import steel from './steel.webp';

export const packImages: Record<string, string> = {
  cavia,
  duviri,
  eidolon,
  holdfasts,
  hollvania,
  'jade-shadows': jadeShadows,
  necralisk,
  ostron,
  solaris,
  steel,
};
