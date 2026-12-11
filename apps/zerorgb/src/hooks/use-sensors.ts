import { useEffect, useState } from "react";
import { fetchSensors } from "@/lib/api";
import type { SystemSensorInfo } from "@/types/api";

/** System sensors from the sensor hub (loaded once per mount; empty while loading or on error). */
export function useSensors(enabled = true): SystemSensorInfo[] {
  const [sensors, setSensors] = useState<SystemSensorInfo[]>([]);
  useEffect(() => {
    if (!enabled) return;
    let dead = false;
    fetchSensors()
      .then((s) => {
        if (!dead) setSensors(s);
      })
      .catch(() => {});
    return () => {
      dead = true;
    };
  }, [enabled]);
  return sensors;
}
