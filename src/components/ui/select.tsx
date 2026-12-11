/**
 * Select — Base UI's select, styled as our control with our overlay for its list.
 *
 * Replaced (2026-12) a styled native `<select>`. The native control drew its option list through
 * the OS, and in WebView2 that list is a plain white box: the one part of the app our tokens
 * could not reach. Base UI's select keeps what the native one gave for free (keyboard, type-ahead,
 * a real listbox for screen readers) and draws the list as our own overlay.
 *
 * Adapted from the Base UI select anatomy (Root → Trigger → Portal → Positioner → Popup → Item);
 * `ui-reference/watermelon`'s select is the Radix one, so only its look was taken:
 * - The trigger is a CONTROL, not a field (restyle 2026-12): `fill` ground, `line-strong` frame,
 *   h-8, 13px medium, our chevron.
 * - The list is the popover's surface (`bg-overlay`, `border-white/12`, `shadow-float`,
 *   `rounded-lg` at `p-1`, rows `rounded-md`: concentric), entering with `data-ws-overlay` like
 *   every other overlay. It drops below the trigger (`alignItemWithTrigger={false}`) rather than
 *   covering it macOS-style, and is at least as wide as the trigger.
 * - The selected row carries a check, so the current value is visible inside a long list.
 *
 * **Layer:** the list takes the `modal` tier, not `dropdown`. A select opens inside dialogs
 * (Settings, the Trades listing form), whose content sits at `modal`; at `dropdown` the list would
 * open behind the dialog that holds it. It portals after the dialog, so at the same tier it paints
 * above it, and nothing can sit above a modal and still be clicked into a select.
 *
 * API: options as data rather than `<option>` children, so a label can be any node and the
 * trigger shows the same label the list does.
 */
import { Select as SelectPrimitive } from '@base-ui/react/select';
import type { ReactNode } from 'react';

import { cn } from '@/lib/utils';

export interface SelectOption<V> {
  value: V;
  label: ReactNode;
}

interface SelectProps<V> {
  value: V;
  onValueChange: (value: V) => void;
  options: ReadonlyArray<SelectOption<V>>;
  disabled?: boolean;
  id?: string;
  className?: string;
  'aria-label'?: string;
}

function Select<V>({
  value,
  onValueChange,
  options,
  disabled,
  id,
  className,
  'aria-label': ariaLabel,
}: SelectProps<V>) {
  return (
    <SelectPrimitive.Root
      items={options}
      value={value}
      disabled={disabled}
      onValueChange={(next) => {
        if (next !== null) onValueChange(next as V);
      }}
    >
      <SelectPrimitive.Trigger
        id={id}
        aria-label={ariaLabel}
        data-slot="select"
        className={cn(
          'inline-flex h-8 min-w-0 cursor-pointer items-center gap-2 rounded-md border border-line-strong',
          'bg-fill pr-2.5 pl-2.5 text-left font-sans text-sm font-medium text-ink hover:bg-fill-hover',
          'transition-[border-color,box-shadow,background-color] duration-150 ease-out',
          'outline-none focus-visible:border-ring focus-visible:ring-2 focus-visible:ring-ring/30',
          'data-popup-open:bg-fill-hover',
          'data-disabled:cursor-not-allowed data-disabled:opacity-50 data-disabled:hover:bg-fill',
          className,
        )}
      >
        <SelectPrimitive.Value className="min-w-0 flex-1 truncate" />
        <SelectPrimitive.Icon className="flex shrink-0 text-ink-dim">
          <i className="ti ti-chevron-down text-sm" aria-hidden="true" />
        </SelectPrimitive.Icon>
      </SelectPrimitive.Trigger>
      <SelectPrimitive.Portal>
        <SelectPrimitive.Positioner
          alignItemWithTrigger={false}
          side="bottom"
          align="start"
          sideOffset={6}
          className="z-(--z-modal)"
        >
          <SelectPrimitive.Popup
            data-slot="select-content"
            data-ws-overlay=""
            className={cn(
              'max-h-[min(var(--available-height),20rem)] min-w-(--anchor-width) origin-(--transform-origin)',
              'overflow-y-auto overscroll-contain rounded-lg border border-white/12 bg-bg-overlay p-1',
              'text-sm text-ink shadow-float outline-none',
            )}
          >
            {options.map((option) => (
              <SelectPrimitive.Item
                key={String(option.value)}
                value={option.value}
                className={cn(
                  'flex cursor-pointer items-center gap-3 rounded-md py-1.5 pr-2 pl-2.5 text-sm outline-none select-none',
                  'text-ink-soft transition-colors duration-150 ease-out',
                  'data-highlighted:bg-fill-hover data-highlighted:text-ink data-selected:text-ink',
                  'data-disabled:pointer-events-none data-disabled:opacity-50',
                )}
              >
                <SelectPrimitive.ItemText className="min-w-0 flex-1 truncate">{option.label}</SelectPrimitive.ItemText>
                <SelectPrimitive.ItemIndicator className="flex shrink-0 text-accent-primary-soft">
                  <i className="ti ti-check text-sm" aria-hidden="true" />
                </SelectPrimitive.ItemIndicator>
              </SelectPrimitive.Item>
            ))}
          </SelectPrimitive.Popup>
        </SelectPrimitive.Positioner>
      </SelectPrimitive.Portal>
    </SelectPrimitive.Root>
  );
}

export { Select };
