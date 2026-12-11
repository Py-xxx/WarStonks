import { createElement, Fragment, type ReactNode } from 'react';

/**
 * Puts a styled node where a `{name}` placeholder sits in a translated string.
 *
 * `Held {held}/{total} parts` wants the held count in its own colour (the shortfall rule: the
 * count you have carries the colour, the requirement stays quiet). Splitting the sentence into a
 * "lead" and a "tail" key hard-codes English word order into every locale. Instead, translate with
 * every variable *except* the slot — `interpolate` leaves an unknown `{held}` in place — and split
 * the result here.
 *
 * A locale that drops the placeholder still renders: the node is simply appended.
 */
export function withSlot(text: string, name: string, node: ReactNode): ReactNode {
  const marker = `{${name}}`;
  const at = text.indexOf(marker);
  if (at === -1) {
    return createElement(Fragment, null, text, ' ', node);
  }
  return createElement(
    Fragment,
    null,
    text.slice(0, at),
    node,
    text.slice(at + marker.length),
  );
}
