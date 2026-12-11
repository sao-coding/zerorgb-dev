import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { errorMessage } from "@/lib/api";

export type MediaPreviewErrorCode = "missing" | "unsupported" | "too_large" | "not_file" | "io";

export interface MediaPreviewResult {
  url?: string;
  error?: string;
  errorCode?: MediaPreviewErrorCode;
}

interface CacheEntry {
  url?: string;
  error?: string;
  errorCode?: MediaPreviewErrorCode;
  refCount: number;
  disposed: boolean;
  listeners: Set<() => void>;
}

const previewCache = new Map<string, CacheEntry>();

function parseMediaError(raw: unknown): { errorCode: MediaPreviewErrorCode; error: string } {
  const msg = typeof raw === "string" ? raw : errorMessage(raw);
  if (msg === "missing") return { errorCode: "missing", error: msg };
  if (msg === "unsupported") return { errorCode: "unsupported", error: msg };
  if (msg === "too_large") return { errorCode: "too_large", error: msg };
  if (msg === "not_file") return { errorCode: "not_file", error: msg };
  if (msg.startsWith("io:")) return { errorCode: "io", error: msg.slice(3) };
  return { errorCode: "io", error: msg };
}

function mimeTypeForPath(path: string): string {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  switch (ext) {
    case "png":
      return "image/png";
    case "jpg":
    case "jpeg":
      return "image/jpeg";
    case "gif":
      return "image/gif";
    default:
      return "application/octet-stream";
  }
}

/**
 * Load a local media file (PNG/JPEG/GIF) via `read_media_preview` and return a ref-counted
 * Blob ObjectURL. Multiple consumers using the same `path` share one read and one ObjectURL.
 */
export function useMediaPreview(path?: string): MediaPreviewResult {
  const [result, setResult] = useState<MediaPreviewResult>(() => {
    if (!path) return {};
    const existing = previewCache.get(path);
    return existing ? { url: existing.url, error: existing.error, errorCode: existing.errorCode } : {};
  });

  useEffect(() => {
    if (!path) {
      setResult({});
      return;
    }

    let cancelled = false;
    let entry = previewCache.get(path);
    const isNew = !entry;

    if (!entry) {
      entry = {
        refCount: 0,
        disposed: false,
        listeners: new Set(),
      };
      previewCache.set(path, entry);
    }

    entry.refCount += 1;
    const sync = () => {
      if (!cancelled) {
        setResult({ url: entry!.url, error: entry!.error, errorCode: entry!.errorCode });
      }
    };
    entry.listeners.add(sync);

    if (entry.url || entry.error) {
      setResult({ url: entry.url, error: entry.error, errorCode: entry.errorCode });
    } else {
      setResult({});
    }

    if (isNew) {
      invoke<ArrayBuffer>("read_media_preview", { path })
        .then((buf) => {
          if (entry!.disposed || entry!.refCount <= 0) return;
          const url = URL.createObjectURL(new Blob([buf], { type: mimeTypeForPath(path) }));
          entry!.url = url;
          entry!.error = undefined;
          entry!.errorCode = undefined;
          for (const listener of entry!.listeners) listener();
        })
        .catch((err) => {
          if (entry!.disposed || entry!.refCount <= 0) return;
          const parsed = parseMediaError(err);
          entry!.url = undefined;
          entry!.error = parsed.error;
          entry!.errorCode = parsed.errorCode;
          for (const listener of entry!.listeners) listener();
        });
    }

    return () => {
      cancelled = true;
      entry!.listeners.delete(sync);
      entry!.refCount -= 1;
      if (entry!.refCount <= 0) {
        entry!.disposed = true;
        if (entry!.url) URL.revokeObjectURL(entry!.url);
        previewCache.delete(path);
      }
    };
  }, [path]);

  return result;
}
