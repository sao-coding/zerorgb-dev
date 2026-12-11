import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { CurvePoint } from "@/types/api";

const W = 420;
const H = 200;
const PAD = { l: 34, r: 12, t: 12, b: 24 };
const T_MIN = 20;
const T_MAX = 100;
const GAP = 1;

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const xOf = (t: number) => PAD.l + ((t - T_MIN) / (T_MAX - T_MIN)) * (W - PAD.l - PAD.r);
const yOf = (p: number) => PAD.t + (1 - p / 100) * (H - PAD.t - PAD.b);

/** Draggable temperature -> duty curve. Points stay sorted by temperature. Keyboard: arrows move, Delete removes. */
export function FanCurveEditor({
  points,
  minPercent,
  currentTemp,
  disabled,
  onChange,
}: {
  points: CurvePoint[];
  minPercent: number;
  currentTemp?: number;
  disabled?: boolean;
  onChange: (p: CurvePoint[]) => void;
}) {
  const { t } = useTranslation();
  const svg = useRef<SVGSVGElement>(null);
  const [active, setActive] = useState<number | null>(null);

  const move = (i: number, temp: number, pct: number) => {
    if (disabled) return;
    const lo = i > 0 ? points[i - 1].temp_c + GAP : T_MIN;
    const hi = i < points.length - 1 ? points[i + 1].temp_c - GAP : T_MAX;
    const next = points.map((p, j) =>
      j === i ? { temp_c: Math.round(clamp(temp, lo, hi)), percent: Math.round(clamp(pct, minPercent, 100)) } : p,
    );
    onChange(next);
  };

  const fromEvent = (e: React.PointerEvent | React.MouseEvent) => {
    const r = svg.current!.getBoundingClientRect();
    const x = ((e.clientX - r.left) / r.width) * W;
    const y = ((e.clientY - r.top) / r.height) * H;
    return {
      temp: T_MIN + ((x - PAD.l) / (W - PAD.l - PAD.r)) * (T_MAX - T_MIN),
      pct: (1 - (y - PAD.t) / (H - PAD.t - PAD.b)) * 100,
    };
  };

  const remove = (i: number) => {
    if (disabled || points.length <= 2) return;
    onChange(points.filter((_, j) => j !== i));
    setActive(null);
  };

  const path = points.map((p) => `${xOf(p.temp_c)},${yOf(p.percent)}`).join(" ");
  const first = points[0];
  const last = points[points.length - 1];

  return (
    <div className="flex flex-col gap-1.5">
      <svg
        ref={svg}
        viewBox={`0 0 ${W} ${H}`}
        className="w-full touch-none rounded-lg border border-border bg-sidebar select-none"
        role="group"
        aria-label={t("fans.curveEditor.aria")}
        onDoubleClick={(e) => {
          if (disabled) return;
          const { temp, pct } = fromEvent(e);
          const tempRounded = Math.round(clamp(temp, T_MIN, T_MAX));
          if (points.some((p) => Math.abs(p.temp_c - tempRounded) < GAP + 1)) return;
          const next = [...points, { temp_c: tempRounded, percent: Math.round(clamp(pct, minPercent, 100)) }].sort(
            (a, b) => a.temp_c - b.temp_c,
          );
          onChange(next);
        }}
      >
        {[0, 25, 50, 75, 100].map((p) => (
          <g key={p}>
            <line x1={PAD.l} x2={W - PAD.r} y1={yOf(p)} y2={yOf(p)} className="stroke-border" strokeWidth={1} />
            <text x={PAD.l - 6} y={yOf(p) + 3} textAnchor="end" className="fill-muted-foreground text-[9px]">
              {p}%
            </text>
          </g>
        ))}
        {[20, 40, 60, 80, 100].map((temp) => (
          <text key={temp} x={xOf(temp)} y={H - 7} textAnchor="middle" className="fill-muted-foreground text-[9px]">
            {temp}°
          </text>
        ))}

        {currentTemp !== undefined && currentTemp >= T_MIN && currentTemp <= T_MAX && (
          <line
            x1={xOf(currentTemp)}
            x2={xOf(currentTemp)}
            y1={PAD.t}
            y2={H - PAD.b}
            stroke="#8AB8FF"
            strokeWidth={1.5}
            strokeDasharray="4 3"
          />
        )}

        {first && last && (
          <polyline
            points={`${xOf(T_MIN)},${yOf(first.percent)} ${path} ${xOf(T_MAX)},${yOf(last.percent)}`}
            fill="none"
            className="stroke-foreground"
            strokeWidth={2}
            strokeLinejoin="round"
          />
        )}
        {points.map((p, i) => (
          <circle
            key={i}
            cx={xOf(p.temp_c)}
            cy={yOf(p.percent)}
            r={active === i ? 6.5 : 5}
            tabIndex={disabled ? -1 : 0}
            role="slider"
            aria-label={t("fans.curveEditor.point", { n: i + 1 })}
            aria-valuemin={T_MIN}
            aria-valuemax={T_MAX}
            aria-valuenow={p.temp_c}
            aria-valuetext={t("fans.curveEditor.pointValue", { temp: p.temp_c, percent: p.percent })}
            className="cursor-grab fill-sidebar stroke-foreground outline-none focus-visible:stroke-ring active:cursor-grabbing"
            strokeWidth={2}
            onPointerDown={(e) => {
              if (disabled) return;
              e.currentTarget.setPointerCapture(e.pointerId);
              setActive(i);
            }}
            onPointerMove={(e) => {
              if (disabled || !e.currentTarget.hasPointerCapture(e.pointerId)) return;
              const { temp, pct } = fromEvent(e);
              move(i, temp, pct);
            }}
            onPointerUp={() => setActive(null)}
            onDoubleClick={(e) => {
              e.stopPropagation();
              remove(i);
            }}
            onFocus={() => setActive(i)}
            onBlur={() => setActive(null)}
            onKeyDown={(e) => {
              if (disabled) return;
              const step = e.shiftKey ? 5 : 1;
              if (e.key === "ArrowLeft") move(i, p.temp_c - step, p.percent);
              else if (e.key === "ArrowRight") move(i, p.temp_c + step, p.percent);
              else if (e.key === "ArrowUp") move(i, p.temp_c, p.percent + step);
              else if (e.key === "ArrowDown") move(i, p.temp_c, p.percent - step);
              else if (e.key === "Delete" || e.key === "Backspace") remove(i);
              else return;
              e.preventDefault();
            }}
          />
        ))}
        {active !== null && points[active] && (
          <text
            x={clamp(xOf(points[active].temp_c), 40, W - 40)}
            y={yOf(points[active].percent) - 10}
            textAnchor="middle"
            className="fill-foreground text-[10px] font-medium"
          >
            {points[active].temp_c}°C · {points[active].percent}%
          </text>
        )}
      </svg>
      <p className="text-xs text-muted-foreground">{t("fans.curveEditor.hint")}</p>
    </div>
  );
}
