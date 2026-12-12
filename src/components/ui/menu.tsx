/**
 * Menu: Base UI's dropdown menu, on our tokens. Added for Market › Charts (redesign 2026-12),
 * whose toolbar opens four menus of switches (Lines, Indicators, Markers, Presets).
 *
 * **Why a menu and not a Popover full of buttons.** A menu has the semantics those rows need
 * (`menuitemcheckbox`, `aria-checked`), arrow-key movement between rows and typeahead, all from
 * Base UI. A popover of buttons would need every one of those written by hand.
 *
 * Surface is the same as `popover.tsx` and `context-menu.tsx` (`bg-overlay`, `white/12` border,
 * `shadow-float`, `rounded-lg` at `p-1`, rows `rounded-md`, 13px), so the three overlays read as
 * one family. Portalled, so no `overflow` ancestor clips it.
 *
 * Rows: `MenuCheckboxItem` stays open on click by default (you usually flip several), has a 16px
 * check column so labels line up whether checked or not, and takes an `aside`, the value it
 * reads on the right (today's figure, "3 in range"). `MenuLabel` is a section heading inside a
 * `MenuGroup`; `aside` on it holds a count ("2 of 3").
 */
import type { ReactNode } from 'react';
import { Menu as MenuPrimitive } from '@base-ui/react/menu';

import { cn } from '@/lib/utils';

function Menu(props: MenuPrimitive.Root.Props) {
  return <MenuPrimitive.Root data-slot="menu" {...props} />;
}

function MenuTrigger(props: MenuPrimitive.Trigger.Props) {
  return <MenuPrimitive.Trigger data-slot="menu-trigger" {...props} />;
}

function MenuContent({
  className,
  align = 'start',
  side = 'bottom',
  sideOffset = 6,
  ...props
}: MenuPrimitive.Popup.Props & Pick<MenuPrimitive.Positioner.Props, 'align' | 'side' | 'sideOffset'>) {
  return (
    <MenuPrimitive.Portal>
      <MenuPrimitive.Positioner align={align} side={side} sideOffset={sideOffset} className="z-(--z-dropdown)">
        <MenuPrimitive.Popup
          data-slot="menu-content"
          data-ws-overlay=""
          className={cn(
            'min-w-56 origin-(--transform-origin) rounded-lg border border-white/12',
            'bg-bg-overlay p-1 text-sm text-ink shadow-float outline-none',
            className,
          )}
          {...props}
        />
      </MenuPrimitive.Positioner>
    </MenuPrimitive.Portal>
  );
}

const ROW_CLASS = cn(
  'flex min-h-7.5 w-full cursor-pointer items-center gap-2 rounded-md px-2 text-sm text-ink outline-none select-none',
  'transition-colors duration-150 ease-out data-highlighted:bg-fill-hover',
  'data-disabled:cursor-default data-disabled:text-ink-faint data-disabled:data-highlighted:bg-transparent',
);

function MenuAside({ children }: { children?: ReactNode }) {
  if (children === null || children === undefined || children === '') return null;
  return <span className="ml-auto pl-3 text-xs whitespace-nowrap text-ink-dim tabular-nums">{children}</span>;
}

function MenuItem({
  className,
  icon,
  aside,
  children,
  ...props
}: MenuPrimitive.Item.Props & { icon?: ReactNode; aside?: ReactNode }) {
  return (
    <MenuPrimitive.Item data-slot="menu-item" className={cn(ROW_CLASS, className)} {...props}>
      <span className="grid size-4 shrink-0 place-items-center text-ink-soft">{icon}</span>
      {children}
      <MenuAside>{aside}</MenuAside>
    </MenuPrimitive.Item>
  );
}

function MenuCheckboxItem({
  className,
  aside,
  children,
  closeOnClick = false,
  ...props
}: MenuPrimitive.CheckboxItem.Props & { aside?: ReactNode }) {
  return (
    <MenuPrimitive.CheckboxItem
      data-slot="menu-checkbox-item"
      closeOnClick={closeOnClick}
      className={cn(ROW_CLASS, className)}
      {...props}
    >
      <span className="grid size-4 shrink-0 place-items-center">
        <MenuPrimitive.CheckboxItemIndicator>
          <i className="ti ti-check text-sm text-ink" aria-hidden="true" />
        </MenuPrimitive.CheckboxItemIndicator>
      </span>
      {children}
      <MenuAside>{aside}</MenuAside>
    </MenuPrimitive.CheckboxItem>
  );
}

function MenuGroup(props: MenuPrimitive.Group.Props) {
  return <MenuPrimitive.Group data-slot="menu-group" {...props} />;
}

function MenuLabel({
  className,
  aside,
  children,
  ...props
}: MenuPrimitive.GroupLabel.Props & { aside?: ReactNode }) {
  return (
    <MenuPrimitive.GroupLabel
      data-slot="menu-label"
      className={cn('flex items-center px-2 pt-2 pb-1 text-xs font-semibold text-ink-dim', className)}
      {...props}
    >
      {children}
      {aside ? <span className="ml-auto font-medium tabular-nums">{aside}</span> : null}
    </MenuPrimitive.GroupLabel>
  );
}

function MenuSeparator({ className, ...props }: MenuPrimitive.Separator.Props) {
  return <MenuPrimitive.Separator className={cn('my-1 h-px bg-line', className)} {...props} />;
}

export { Menu, MenuTrigger, MenuContent, MenuItem, MenuCheckboxItem, MenuGroup, MenuLabel, MenuSeparator };
