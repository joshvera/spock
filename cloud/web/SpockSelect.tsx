import { Select } from "@cloudflare/kumo";
import { Fragment, useMemo } from "react";

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface SelectOptionGroup {
  label: string;
  options: ReadonlyArray<SelectOption>;
}

export function SpockSelect({
  value,
  onChange,
  options,
  groups,
  size = "base",
  disabled = false,
  className,
  "aria-label": ariaLabel,
  placeholder,
}: {
  value: string;
  onChange: (value: string) => void;
  options?: ReadonlyArray<SelectOption>;
  groups?: ReadonlyArray<SelectOptionGroup>;
  size?: "xs" | "sm" | "base";
  disabled?: boolean;
  className?: string;
  "aria-label"?: string;
  placeholder?: string;
}) {
  const itemsMap = useMemo(() => {
    const map: Record<string, string> = {};
    if (options) {
      for (const opt of options) map[opt.value] = opt.label;
    }
    if (groups) {
      for (const g of groups) {
        for (const opt of g.options) map[opt.value] = opt.label;
      }
    }
    return map;
  }, [options, groups]);

  return (
    <Select
      value={value}
      onValueChange={(next) => {
        if (typeof next === "string") onChange(next);
      }}
      items={itemsMap}
      size={size}
      disabled={disabled}
      placeholder={placeholder}
      aria-label={ariaLabel}
      className={className}
    >
      {options?.map((opt) => (
        <Select.Option key={opt.value} value={opt.value} disabled={opt.disabled}>
          {opt.label}
        </Select.Option>
      ))}
      {groups?.map((g, idx) => (
        <Fragment key={g.label}>
          {idx > 0 && <Select.Separator />}
          <Select.Group>
            <Select.GroupLabel>{g.label}</Select.GroupLabel>
            {g.options.map((opt) => (
              <Select.Option key={opt.value} value={opt.value} disabled={opt.disabled}>
                {opt.label}
              </Select.Option>
            ))}
          </Select.Group>
        </Fragment>
      ))}
    </Select>
  );
}
