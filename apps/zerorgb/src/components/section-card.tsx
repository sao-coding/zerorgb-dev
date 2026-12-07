import type { ReactNode } from "react";
import { cn } from "cn";

/** Titled panel used by every device editor so headers, spacing and empty states stay consistent. */
export function SectionCard({
  title,
  description,
  icon,
  meta,
  actions,
  children,
  className,
  bodyClassName,
}: {
  title: ReactNode;
  description?: ReactNode;
  icon?: ReactNode;
  /** Small inline info/badges next to the title. */
  meta?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  className?: string;
  bodyClassName?: string;
}) {
  return (
    <section className={cn("flex flex-col rounded-xl bg-card text-card-foreground ring-1 ring-foreground/10", className)}>
      <header className="flex items-center justify-between gap-3 border-b border-border/60 px-4 py-3">
        <div className="flex min-w-0 items-center gap-2">
          {icon && <span className="text-muted-foreground [&_svg]:size-4">{icon}</span>}
          <div className="min-w-0">
            <h3 className="flex flex-wrap items-center gap-2 text-sm leading-snug font-medium">{title}{meta}</h3>
            {description && <p className="text-xs text-muted-foreground">{description}</p>}
          </div>
        </div>
        {actions && <div className="flex shrink-0 items-center gap-2">{actions}</div>}
      </header>
      <div className={cn("flex flex-col gap-4 p-4", bodyClassName)}>{children}</div>
    </section>
  );
}

/** Dashed placeholder for "nothing here yet" states. */
export function EmptyState({ icon, title, hint }: { icon?: ReactNode; title: string; hint?: string }) {
  return (
    <div className="flex flex-col items-center justify-center gap-1 rounded-xl border border-dashed p-8 text-center">
      {icon && <span className="mb-1 text-muted-foreground [&_svg]:size-6">{icon}</span>}
      <p className="text-sm font-medium">{title}</p>
      {hint && <p className="text-xs text-muted-foreground">{hint}</p>}
    </div>
  );
}
