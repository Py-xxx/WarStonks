import { Switch } from '@/components/ui/switch';

/** A switch with its name beside it, for a section's header line. */
export function SwitchLabel({
  label,
  checked,
  onChange,
}: {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="flex cursor-pointer items-center gap-2 text-ink-soft">
      {label}
      <Switch checked={checked} aria-label={label} onCheckedChange={onChange} />
    </label>
  );
}
