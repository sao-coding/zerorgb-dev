import { useEffect, useState } from "react";
import { displayPreview } from "@/lib/api";
import type { DisplayMode } from "@/types/api";

/** Refresh period for live previews (sensor values and the clock move). */
const REFRESH_MS = 1500;

/**
 * Real frame of a gauge / panel as the runtime draws it (current sensor readings, example values
 * when a sensor has none). Re-renders shortly after `mode` changes and then every ~1.5 s.
 * Returns `undefined` while loading, for other modes or when the preview is unavailable.
 */
export function useLivePreview(
  target: { device: string; display: string } | undefined,
  mode: DisplayMode | undefined,
  rotation: number,
): string | undefined {
  const [url, setUrl] = useState<string>();
  const live = mode?.mode === "gauge" || mode?.mode === "panel";
  const modeKey = live ? JSON.stringify(mode) : "";
  const device = target?.device;
  const display = target?.display;

  useEffect(() => {
    if (!live || !device || !display || !mode) {
      setUrl(undefined);
      return;
    }
    let dead = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const run = () => {
      displayPreview(device, display, "", "cover", rotation, mode)
        .then((u) => {
          if (!dead) setUrl(u);
        })
        .catch(() => {
          if (!dead) setUrl(undefined);
        })
        .finally(() => {
          if (!dead) timer = setTimeout(run, REFRESH_MS);
        });
    };
    timer = setTimeout(run, 120);
    return () => {
      dead = true;
      clearTimeout(timer);
    };
    // `mode` is covered by `modeKey`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [live, device, display, rotation, modeKey]);

  return live ? url : undefined;
}
