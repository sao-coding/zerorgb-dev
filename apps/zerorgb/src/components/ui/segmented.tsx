import * as React from "react"
import { cn } from "cn"

export interface SegmentedOption<T extends string | number> {
  value: T
  label: React.ReactNode
  icon?: React.ReactNode
  disabled?: boolean
  title?: string
}

/** Single-choice segmented control (radiogroup with roving focus and arrow-key navigation). */
function Segmented<T extends string | number>({
  value,
  options,
  onChange,
  ariaLabel,
  size = "default",
  fill = false,
  disabled = false,
  className,
}: {
  value: T
  options: SegmentedOption<T>[]
  onChange: (v: T) => void
  ariaLabel: string
  size?: "sm" | "default"
  /** Stretch segments to share the full width. */
  fill?: boolean
  disabled?: boolean
  className?: string
}) {
  const refs = React.useRef<(HTMLButtonElement | null)[]>([])
  const enabled = options.map((o, i) => (o.disabled ? -1 : i)).filter((i) => i >= 0)

  const onKeyDown = (e: React.KeyboardEvent, index: number) => {
    const dir = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0
    if (!dir || enabled.length === 0) return
    e.preventDefault()
    const pos = enabled.indexOf(index)
    const next = enabled[(pos + dir + enabled.length) % enabled.length]
    refs.current[next]?.focus()
    onChange(options[next].value)
  }

  const selectedIndex = options.findIndex((o) => o.value === value)
  return (
    <div
      role="radiogroup"
      aria-label={ariaLabel}
      data-slot="segmented"
      className={cn("inline-flex gap-0.5 rounded-lg bg-muted p-0.5", fill && "flex w-full", className)}
    >
      {options.map((o, i) => {
        const checked = o.value === value
        return (
          <button
            key={String(o.value)}
            ref={(el) => {
              refs.current[i] = el
            }}
            type="button"
            role="radio"
            aria-checked={checked}
            title={o.title}
            tabIndex={checked || (selectedIndex < 0 && i === enabled[0]) ? 0 : -1}
            disabled={disabled || o.disabled}
            onClick={() => onChange(o.value)}
            onKeyDown={(e) => onKeyDown(e, i)}
            className={cn(
              "inline-flex items-center justify-center gap-1.5 rounded-md font-medium whitespace-nowrap text-muted-foreground transition-colors outline-none hover:text-foreground focus-visible:ring-3 focus-visible:ring-ring/50 disabled:pointer-events-none disabled:opacity-50 aria-checked:bg-background aria-checked:text-foreground aria-checked:shadow-sm dark:aria-checked:bg-input/60 [&_svg]:size-3.5",
              size === "sm" ? "h-6 px-2 text-xs" : "h-7 px-3 text-[0.8rem]",
              fill && "flex-1"
            )}
          >
            {o.icon}
            {o.label}
          </button>
        )
      })}
    </div>
  )
}

export { Segmented }
