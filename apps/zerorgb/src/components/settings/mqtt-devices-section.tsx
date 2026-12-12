import { useEffect, useState } from "react";
import { Copy, Lightbulb, Loader2, Plus, Radio, RefreshCw, Search, Server, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { SectionCard } from "@/components/section-card";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Segmented } from "@/components/ui/segmented";
import { Separator } from "@/components/ui/separator";
import { Switch } from "@/components/ui/switch";
import {
  errorMessage,
  getDiscoveredMqttLights,
  getMqttBrokerStatus,
  getMqttConfig,
  getMqttStatus,
  getMqttSubscriptions,
  onMqttBroker,
  onMqttDiscovered,
  onMqttStatus,
  scanMqtt,
  setMqttConfig,
  testMqttConnection,
} from "@/lib/api";
import { notify } from "@/lib/notify";
import type {
  BrokerStatus,
  DiscoveredMqttLight,
  DiscoverySource,
  MqttConfig,
  MqttLightConfig,
  MqttLightPreset,
  MqttMode,
  MqttStatus,
} from "@/types/api";

const EMPTY_BROKER: BrokerStatus = { listening: false, lan: false, clients: [] };

/** How long after pressing Scan we wait for retained discovery messages before reporting none. */
const SCAN_WAIT_MS = 6000;

type ErrorKind = "auth" | "refused" | "timeout" | "unreachable" | "other";

/** Classify a raw rumqttc / OS error string so the UI can explain it. */
function classifyError(message: string): ErrorKind {
  const m = message.toLowerCase();
  if (/badusernameorpassword|bad user|notauthorized|not authorized|badclientid|refusenotauthorized/.test(m)) return "auth";
  if (/refused|10061|os error 111/.test(m)) return "refused";
  if (/timed out|timeout|10060|os error 110/.test(m)) return "timeout";
  if (/lookup|resolve|unreachable|10051|10065|no route|os error 113|name or service/.test(m)) return "unreachable";
  return "other";
}

interface ScanState {
  running: boolean;
  /** A scan finished at least once since the page was opened. */
  done: boolean;
  topics: string[];
}

const EMPTY_CONFIG: MqttConfig = {
  version: 2,
  enabled: false,
  mode: "external",
  builtin: { enabled: false, port: 1883, lan: true, username: "zerorgb", password: "" },
  host: "",
  port: 1883,
  username: "",
  password: "",
  tls: false,
  tls_allow_self_signed: false,
  client_id: "",
  zigbee2mqtt_base_topic: "zigbee2mqtt",
  wled_topic_prefix: "wled",
  discovery_prefix: "homeassistant",
  lights: [],
};

const DEFAULT_TEMPLATE = '{"r":{r},"g":{g},"b":{b},"brightness":{brightness}}';

function newLightId(lights: MqttLightConfig[]): string {
  let n = lights.length + 1;
  while (lights.some((l) => l.id === `mqtt_light_${n}`)) {
    n += 1;
  }
  return `mqtt_light_${n}`;
}

export function MqttDevicesSection() {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<MqttConfig>(EMPTY_CONFIG);
  const [loaded, setLoaded] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [scan, setScan] = useState<ScanState>({ running: false, done: false, topics: [] });
  const [status, setStatus] = useState<MqttStatus>({ state: "disconnected" });
  const [discovered, setDiscovered] = useState<DiscoveredMqttLight[]>([]);
  const [broker, setBroker] = useState<BrokerStatus>(EMPTY_BROKER);
  const [topicOverrides, setTopicOverrides] = useState<Record<string, string>>({});

  useEffect(() => {
    let active = true;
    void Promise.all([getMqttConfig(), getMqttStatus(), getDiscoveredMqttLights()])
      .then(([cfg, st, disc]) => {
        if (!active) return;
        setDraft({
          ...cfg,
          username: cfg.username ?? "",
          password: cfg.password ?? "",
        });
        setStatus(st);
        setDiscovered(disc);
        setLoaded(true);
      })
      .catch((e) => {
        if (active) notify.error(errorMessage(e));
      });

    let unStatus: (() => void) | undefined;
    let unDisc: (() => void) | undefined;
    void onMqttStatus((st) => setStatus(st)).then((u) => {
      if (active) unStatus = u;
      else u();
    });
    void onMqttDiscovered((list) => setDiscovered(list)).then((u) => {
      if (active) unDisc = u;
      else u();
    });

    return () => {
      active = false;
      unStatus?.();
      unDisc?.();
    };
  }, []);

  // The built-in broker pushes every state / client change; no polling.
  useEffect(() => {
    let active = true;
    let un: (() => void) | undefined;
    void getMqttBrokerStatus()
      .then((b) => active && setBroker(b))
      .catch(() => {});
    void onMqttBroker((b) => setBroker(b)).then((u) => {
      if (active) un = u;
      else u();
    });
    return () => {
      active = false;
      un?.();
    };
  }, []);

  const copySecret = async (value: string) => {
    try {
      await navigator.clipboard.writeText(value);
      notify.success(t("settings.mqtt.copied"));
    } catch (e) {
      notify.error(errorMessage(e));
    }
  };

  const saveConfig = async (cfg: MqttConfig): Promise<boolean> => {
    setSaving(true);
    try {
      const saved = await setMqttConfig(cfg);
      setDraft({
        ...saved,
        username: saved.username ?? "",
        password: saved.password ?? "",
      });
      notify.success(t("settings.mqtt.saved"));
      return true;
    } catch (e) {
      notify.error(errorMessage(e));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const toggleBuiltinServer = async (checked: boolean) => {
    const prev = draft;
    const next: MqttConfig = {
      ...draft,
      builtin: { ...draft.builtin, enabled: checked },
      // If disconnecting the built-in broker while the client was targeting it, disconnect client too.
      enabled: !checked && draft.mode === "built_in" ? false : draft.enabled,
    };
    setDraft(next);
    const ok = await saveConfig(next);
    if (!ok) setDraft(prev);
  };

  const toggleClientConnection = async (checked: boolean) => {
    const prev = draft;
    const next: MqttConfig = { ...draft, enabled: checked };
    setDraft(next);
    const ok = await saveConfig(next);
    if (!ok) setDraft(prev);
  };

  const handleTest = async () => {
    setTesting(true);
    try {
      await testMqttConnection(draft);
      notify.success(t("settings.mqtt.testOk"));
    } catch (e) {
      notify.error(errorMessage(e));
    } finally {
      setTesting(false);
    }
  };

  // One step: validates the entered settings, connects, then re-requests
  // retained discovery messages. Connection progress shows in the connection card.
  const handleScan = async () => {
    setScan((s) => ({ ...s, running: true }));
    try {
      const saved = await scanMqtt(draft);
      setDraft({ ...saved, username: saved.username ?? "", password: saved.password ?? "" });
      window.setTimeout(() => {
        void Promise.all([getDiscoveredMqttLights(), getMqttSubscriptions()])
          .then(([list, topics]) => {
            setDiscovered(list);
            setScan({ running: false, done: true, topics });
          })
          .catch(() => setScan((s) => ({ ...s, running: false, done: true })));
      }, SCAN_WAIT_MS);
    } catch (e) {
      setScan((s) => ({ ...s, running: false }));
      notify.error(errorMessage(e));
    }
  };

  const addBlankLight = () => {
    setDraft((d) => ({
      ...d,
      lights: [
        ...d.lights,
        {
          id: newLightId(d.lights),
          name: "",
          enabled: true,
          preset: "ha_json",
          command_topic: "",
          state_topic: "",
          payload_template: "",
          max_hz: 10,
        },
      ],
    }));
  };

  const updateLight = (idx: number, patch: Partial<MqttLightConfig>) => {
    setDraft((d) => ({
      ...d,
      lights: d.lights.map((l, i) => (i === idx ? { ...l, ...patch } : l)),
    }));
  };

  const toggleLightEnabled = (idx: number, enabled: boolean) => {
    const nextCfg: MqttConfig = {
      ...draft,
      lights: draft.lights.map((l, i) => (i === idx ? { ...l, enabled } : l)),
    };
    setDraft(nextCfg);
    void saveConfig(nextCfg);
  };

  const removeLight = (idx: number) => {
    setDraft((d) => ({
      ...d,
      lights: d.lights.filter((_, i) => i !== idx),
    }));
  };

  const addDiscoveredLight = (item: DiscoveredMqttLight) => {
    const commandTopic = (topicOverrides[item.origin] ?? item.command_topic).trim();
    if (!commandTopic) return;
    const nextLight: MqttLightConfig = {
      id: item.id,
      name: item.name,
      enabled: true,
      preset: item.preset,
      command_topic: commandTopic,
      state_topic: item.state_topic ?? "",
      payload_template: "",
      max_hz: 10,
      effects: item.effects ?? [],
      brightness_scale: item.brightness_scale ?? null,
    };
    const nextCfg: MqttConfig = {
      ...draft,
      lights: [...draft.lights, nextLight],
    };
    setDraft(nextCfg);
    if (!nextCfg.enabled || nextCfg.mode === "built_in" || nextCfg.host.trim() !== "") {
      void saveConfig(nextCfg);
    }
  };

  const presetLabels: Record<MqttLightPreset, string> = {
    ha_json: t("settings.mqtt.presetJson"),
    wled: t("settings.mqtt.presetWled"),
    tasmota: t("settings.mqtt.presetTasmota"),
    generic_template: t("settings.mqtt.presetTemplate"),
  };

  const sourceLabels: Record<DiscoverySource, string> = {
    zigbee2mqtt: "Zigbee2MQTT",
    tasmota: "Tasmota",
    wled_mqtt: "WLED",
    wled_mdns: "WLED (mDNS)",
    mqtt_discovery: t("settings.mqtt.sourceMqttDiscovery"),
  };

  const brokerAddr = `${broker.lan ? "0.0.0.0" : "127.0.0.1"}:${broker.port ?? draft.builtin.port}`;

  const brokerBadge = broker.error ? (
    <Badge variant="destructive">{t("settings.mqtt.brokerStatusError")}</Badge>
  ) : broker.listening ? (
    <Badge variant="outline" className="gap-1.5">
      <span className="size-1.5 rounded-full bg-emerald-500" />
      {t("settings.mqtt.brokerStatusRunning", { addr: brokerAddr })}
    </Badge>
  ) : (
    <Badge variant="secondary">{t("settings.mqtt.brokerStatusStopped")}</Badge>
  );

  const statusBadge = (() => {
    switch (status.state) {
      case "connected":
        return (
          <Badge variant="outline" className="gap-1.5">
            <span className="size-1.5 rounded-full bg-emerald-500" />
            {t("settings.mqtt.statusConnected")}
          </Badge>
        );
      case "connecting":
        return (
          <Badge variant="outline" className="gap-1.5">
            <span className="size-1.5 rounded-full bg-amber-500" />
            {t("settings.mqtt.statusConnecting", { attempt: status.attempt })}
          </Badge>
        );
      case "error":
        return <Badge variant="destructive">{t("settings.mqtt.statusError")}</Badge>;
      case "disconnected":
        return <Badge variant="secondary">{t("settings.mqtt.statusDisconnected")}</Badge>;
    }
  })();

  const errorDetail =
    status.state === "error"
      ? status.message
      : status.state === "connecting" && status.last_error
        ? status.last_error
        : null;
  const errorKind = errorDetail ? classifyError(errorDetail) : null;
  const target =
    draft.mode === "built_in" ? `127.0.0.1:${draft.builtin.port}` : `${draft.host || "?"}:${draft.port}`;
  const isConnected = status.state === "connected";

  return (
    <div className="flex flex-col gap-4">
      {/* Card 1: Built-in MQTT Broker */}
      <SectionCard
        title={t("settings.mqtt.brokerCardTitle")}
        description={t("settings.mqtt.brokerCardDescription")}
        icon={<Server />}
        meta={brokerBadge}
        actions={
          <div className="flex items-center gap-2">
            <Label htmlFor="mqtt-builtin-enabled" className="text-xs font-normal text-muted-foreground">
              {t("settings.mqtt.runBuiltinServer")}
            </Label>
            <Switch
              id="mqtt-builtin-enabled"
              disabled={!loaded || saving}
              checked={draft.builtin.enabled}
              onCheckedChange={(checked) => void toggleBuiltinServer(checked)}
            />
          </div>
        }
      >
        <div
          role="status"
          className={`flex flex-col gap-1 rounded-lg border px-3 py-2 text-xs ${
            broker.error ? "border-destructive/40 bg-destructive/10" : "bg-muted/40"
          }`}
        >
          <div className="flex items-center gap-2 font-medium">
            {broker.error && <span className="size-2 rounded-full bg-destructive" />}
            {!broker.error && broker.listening && <span className="size-2 rounded-full bg-emerald-500" />}
            {!broker.error && !broker.listening && <span className="size-2 rounded-full bg-muted-foreground/50" />}
            <span>
              {broker.error
                ? broker.error
                : broker.listening
                  ? t("settings.mqtt.brokerListeningOn", { addr: brokerAddr })
                  : t("settings.mqtt.brokerStoppedHint")}
            </span>
          </div>
        </div>

        <div className="grid gap-3 sm:grid-cols-2">
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-builtin-port">{t("settings.mqtt.port")}</Label>
            <Input
              id="mqtt-builtin-port"
              type="number"
              min={1}
              max={65535}
              className="tabular-nums"
              value={draft.builtin.port}
              onChange={(e) =>
                setDraft((d) => ({
                  ...d,
                  builtin: { ...d.builtin, port: Math.max(1, Math.min(65535, Number(e.target.value) || 1883)) },
                }))
              }
            />
          </div>
          <div className="flex flex-col justify-end gap-1">
            <div className="flex items-center justify-between gap-2">
              <Label htmlFor="mqtt-builtin-lan">{t("settings.mqtt.builtinLan")}</Label>
              <Switch
                id="mqtt-builtin-lan"
                checked={draft.builtin.lan}
                onCheckedChange={(lan) => setDraft((d) => ({ ...d, builtin: { ...d.builtin, lan } }))}
              />
            </div>
            {draft.builtin.lan && (
              <p className="text-xs text-muted-foreground">{t("settings.mqtt.builtinLanWarning")}</p>
            )}
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-builtin-user">{t("settings.mqtt.username")}</Label>
            <div className="flex gap-2">
              <Input
                id="mqtt-builtin-user"
                value={draft.builtin.username}
                onChange={(e) =>
                  setDraft((d) => ({ ...d, builtin: { ...d.builtin, username: e.target.value } }))
                }
              />
              <Button
                type="button"
                variant="outline"
                size="icon"
                aria-label={t("settings.mqtt.copy")}
                onClick={() => void copySecret(draft.builtin.username)}
              >
                <Copy />
              </Button>
            </div>
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-builtin-pass">{t("settings.mqtt.password")}</Label>
            <div className="flex gap-2">
              <Input
                id="mqtt-builtin-pass"
                readOnly
                className="font-mono"
                placeholder={t("settings.mqtt.builtinPasswordPending")}
                value={draft.builtin.password ?? ""}
              />
              <Button
                type="button"
                variant="outline"
                size="icon"
                aria-label={t("settings.mqtt.copy")}
                disabled={!draft.builtin.password}
                onClick={() => void copySecret(draft.builtin.password ?? "")}
              >
                <Copy />
              </Button>
              <Button
                type="button"
                variant="outline"
                size="icon"
                aria-label={t("settings.mqtt.regenerate")}
                title={t("settings.mqtt.regenerate")}
                disabled={saving}
                onClick={() => void saveConfig({ ...draft, builtin: { ...draft.builtin, password: "" } })}
              >
                <RefreshCw />
              </Button>
            </div>
            <p className="text-xs text-muted-foreground">{t("settings.mqtt.builtinPasswordHint")}</p>
          </div>
        </div>

        <div className="flex flex-col gap-1.5">
          <h4 className="text-sm font-medium">
            {t("settings.mqtt.builtinClients", { count: broker.clients.length })}
          </h4>
          {broker.clients.length === 0 ? (
            <p className="text-xs text-muted-foreground">{t("settings.mqtt.builtinNoClients")}</p>
          ) : (
            <ul className="divide-y rounded-lg border text-xs">
              {broker.clients.map((c) => (
                <li
                  key={`${c.client_id}-${c.remote_addr}`}
                  className="flex items-center justify-between gap-2 px-3 py-1.5"
                >
                  <span className="truncate font-mono">{c.client_id || "—"}</span>
                  <span className="tabular-nums text-muted-foreground">
                    {c.remote_addr} ·{" "}
                    {t("settings.mqtt.builtinClientSince", {
                      time: new Date(c.connected_at * 1000).toLocaleTimeString(),
                    })}
                  </span>
                </li>
              ))}
            </ul>
          )}
        </div>

        <div className="flex justify-end">
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={!loaded || saving}
            onClick={() => void saveConfig(draft)}
          >
            {saving && <Loader2 className="animate-spin" />}
            {t("settings.mqtt.saveBroker")}
          </Button>
        </div>
      </SectionCard>

      {/* Card 2: MQTT Client Connection */}
      <SectionCard
        title={t("settings.mqtt.connectionCardTitle")}
        description={t("settings.mqtt.connectionCardDescription")}
        icon={<Radio />}
        meta={statusBadge}
        actions={
          <div className="flex items-center gap-2">
            <Label htmlFor="mqtt-connect" className="text-xs font-normal text-muted-foreground">
              {t("settings.mqtt.connect")}
            </Label>
            <Switch
              id="mqtt-connect"
              disabled={!loaded || saving || (draft.mode === "built_in" && !draft.builtin.enabled)}
              checked={draft.enabled}
              onCheckedChange={(checked) => void toggleClientConnection(checked)}
            />
          </div>
        }
      >
        <div
          role="status"
          className={`flex flex-col gap-1 rounded-lg border px-3 py-2 text-xs ${
            errorDetail ? "border-destructive/40 bg-destructive/10" : "bg-muted/40"
          }`}
        >
          <div className="flex items-center gap-2 font-medium">
            {status.state === "connected" && <span className="size-2 rounded-full bg-emerald-500" />}
            {status.state === "connecting" && <Loader2 className="size-3.5 animate-spin text-amber-500" />}
            {status.state === "error" && <span className="size-2 rounded-full bg-destructive" />}
            {status.state === "disconnected" && <span className="size-2 rounded-full bg-muted-foreground/50" />}
            <span>
              {status.state === "connected" && t("settings.mqtt.statusConnectedTo", { target })}
              {status.state === "connecting" &&
                t("settings.mqtt.statusConnectingTo", { target, attempt: status.attempt })}
              {status.state === "error" &&
                (errorKind === "auth"
                  ? t("settings.mqtt.statusAuthError")
                  : t("settings.mqtt.statusCannotReach", { target }))}
              {status.state === "disconnected" && t("settings.mqtt.statusDisconnectedLine")}
            </span>
          </div>
          {errorDetail && (
            <>
              {errorKind && errorKind !== "other" && (
                <p className="text-destructive">{t(`settings.mqtt.err_${errorKind}`)}</p>
              )}
              <p className="break-all font-mono text-[11px] text-muted-foreground">
                {t("settings.mqtt.lastError")}: {errorDetail}
              </p>
            </>
          )}
        </div>

        <div className="flex flex-col gap-1.5">
          <Label>{t("settings.mqtt.connectTo")}</Label>
          <Segmented<MqttMode>
            ariaLabel={t("settings.mqtt.connectTo")}
            value={draft.mode}
            disabled={!loaded}
            onChange={(mode) => setDraft((d) => ({ ...d, mode }))}
            options={[
              {
                value: "built_in",
                label: t("settings.mqtt.modeBuiltIn"),
                disabled: !draft.builtin.enabled,
                title: !draft.builtin.enabled ? t("settings.mqtt.builtinDisabledHint") : undefined,
              },
              { value: "external", label: t("settings.mqtt.modeExternal") },
            ]}
          />
          {!draft.builtin.enabled && (
            <p className="text-xs text-muted-foreground">{t("settings.mqtt.builtinDisabledHint")}</p>
          )}
        </div>

        <div className="grid gap-3 sm:grid-cols-2">
          {draft.mode === "external" && (
            <>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="mqtt-host">{t("settings.mqtt.host")}</Label>
                <Input
                  id="mqtt-host"
                  placeholder="192.168.1.10"
                  value={draft.host}
                  onChange={(e) => setDraft((d) => ({ ...d, host: e.target.value }))}
                />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="mqtt-port">{t("settings.mqtt.port")}</Label>
                <Input
                  id="mqtt-port"
                  type="number"
                  min={1}
                  max={65535}
                  className="tabular-nums"
                  value={draft.port}
                  onChange={(e) =>
                    setDraft((d) => ({
                      ...d,
                      port: Math.max(1, Math.min(65535, Number(e.target.value) || 1883)),
                    }))
                  }
                />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="mqtt-username">{t("settings.mqtt.username")}</Label>
                <Input
                  id="mqtt-username"
                  placeholder={t("settings.mqtt.optional")}
                  value={draft.username ?? ""}
                  onChange={(e) => setDraft((d) => ({ ...d, username: e.target.value }))}
                />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="mqtt-password">{t("settings.mqtt.password")}</Label>
                <Input
                  id="mqtt-password"
                  type="password"
                  placeholder={t("settings.mqtt.optional")}
                  value={draft.password ?? ""}
                  onChange={(e) => setDraft((d) => ({ ...d, password: e.target.value }))}
                />
              </div>
            </>
          )}
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-client-id">{t("settings.mqtt.clientId")}</Label>
            <Input
              id="mqtt-client-id"
              value={draft.client_id}
              onChange={(e) => setDraft((d) => ({ ...d, client_id: e.target.value }))}
            />
          </div>
          {draft.mode === "external" && (
            <div className="flex flex-col justify-end gap-2">
              <div className="flex items-center justify-between gap-2">
                <Label htmlFor="mqtt-tls">{t("settings.mqtt.tls")}</Label>
                <Switch
                  id="mqtt-tls"
                  checked={draft.tls}
                  onCheckedChange={(checked) => setDraft((d) => ({ ...d, tls: checked }))}
                />
              </div>
              {draft.tls && (
                <div className="flex items-center justify-between gap-2">
                  <Label htmlFor="mqtt-self-signed" className="text-xs font-normal text-muted-foreground">
                    {t("settings.mqtt.allowSelfSigned")}
                  </Label>
                  <Switch
                    id="mqtt-self-signed"
                    checked={draft.tls_allow_self_signed}
                    onCheckedChange={(checked) =>
                      setDraft((d) => ({ ...d, tls_allow_self_signed: checked }))
                    }
                  />
                </div>
              )}
            </div>
          )}
        </div>

        <div className="grid gap-3 sm:grid-cols-3">
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-z2m-base">{t("settings.mqtt.z2mBase")}</Label>
            <Input
              id="mqtt-z2m-base"
              value={draft.zigbee2mqtt_base_topic}
              onChange={(e) => setDraft((d) => ({ ...d, zigbee2mqtt_base_topic: e.target.value }))}
            />
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-wled-prefix">{t("settings.mqtt.wledPrefix")}</Label>
            <Input
              id="mqtt-wled-prefix"
              value={draft.wled_topic_prefix}
              onChange={(e) => setDraft((d) => ({ ...d, wled_topic_prefix: e.target.value }))}
            />
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="mqtt-disc-prefix">{t("settings.mqtt.discoveryPrefix")}</Label>
            <Input
              id="mqtt-disc-prefix"
              value={draft.discovery_prefix}
              onChange={(e) => setDraft((d) => ({ ...d, discovery_prefix: e.target.value }))}
            />
          </div>
        </div>

        <div className="flex flex-wrap justify-end gap-2 pt-1">
          {draft.mode === "external" && (
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!loaded || testing || !draft.host.trim()}
              onClick={() => void handleTest()}
            >
              {testing && <Loader2 className="animate-spin" />}
              {t("settings.mqtt.testConnection")}
            </Button>
          )}
          <Button
            type="button"
            size="sm"
            disabled={!loaded || saving}
            onClick={() => void saveConfig(draft)}
          >
            {saving && <Loader2 className="animate-spin" />}
            {t("settings.mqtt.saveConnection")}
          </Button>
        </div>
      </SectionCard>

      {/* Card 3: MQTT Lights */}
      <SectionCard
        title={t("settings.mqtt.lightsCardTitle")}
        description={t("settings.mqtt.lightsCardDescription")}
        icon={<Lightbulb />}
        actions={
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!loaded || scan.running}
              onClick={() => void handleScan()}
            >
              {scan.running ? <Loader2 className="animate-spin" /> : <Search />}
              {scan.running ? t("settings.mqtt.scanning") : t("settings.mqtt.scan")}
            </Button>
            <Button type="button" variant="outline" size="sm" onClick={addBlankLight}>
              <Plus /> {t("settings.mqtt.addLight")}
            </Button>
          </div>
        }
      >
        {!isConnected && (
          <p className="rounded-lg border border-border/60 bg-muted/40 px-3 py-2 text-xs text-muted-foreground">
            {t("settings.mqtt.lightsDisabledHint")}
          </p>
        )}

        <div className="flex flex-col gap-3">
          <div>
            <h4 className="text-sm font-medium">{t("settings.mqtt.discoveredTitle")}</h4>
            <p className="text-xs text-muted-foreground">{t("settings.mqtt.discoveredDescription")}</p>
          </div>

          {(scan.running || scan.done) && (
            <p className="text-xs text-muted-foreground" role="status">
              {scan.running
                ? t("settings.mqtt.scanRunning", { target })
                : t("settings.mqtt.scanFound", { count: discovered.length })}
            </p>
          )}

          {discovered.length === 0 ? (
            scan.done && !scan.running ? (
              <div className="flex flex-col gap-1 rounded-lg border border-dashed p-3 text-xs">
                <p className="font-medium">{t("settings.mqtt.scanNone")}</p>
                {!isConnected ? (
                  <p className="text-muted-foreground">{t("settings.mqtt.scanNoneNotConnected")}</p>
                ) : (
                  <>
                    <p className="text-muted-foreground">
                      {t("settings.mqtt.scanNoneHint", { target, prefix: draft.discovery_prefix })}
                    </p>
                    <ul className="list-disc pl-4 font-mono text-[11px] text-muted-foreground">
                      {scan.topics.map((topic) => (
                        <li key={topic}>{topic}</li>
                      ))}
                    </ul>
                  </>
                )}
              </div>
            ) : (
              <p className="text-xs text-muted-foreground">{t("settings.mqtt.noDiscovered")}</p>
            )
          ) : (
            <div className="flex flex-col gap-2">
              {discovered.map((item) => {
                const effectiveTopic = topicOverrides[item.origin] ?? item.command_topic;
                const alreadyAdded = draft.lights.some(
                  (l) => l.command_topic.trim() === effectiveTopic.trim(),
                );
                return (
                  <div
                    key={`${item.source}-${item.origin}-${item.command_topic}`}
                    className="flex flex-col gap-2 rounded-lg border p-2.5 sm:flex-row sm:items-center sm:justify-between"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="text-sm font-medium">{item.name}</span>
                        <Badge variant="outline">{sourceLabels[item.source]}</Badge>
                      </div>
                      <p className="truncate text-xs text-muted-foreground">{item.origin}</p>
                    </div>
                    <div className="flex items-center gap-2">
                      <Input
                        className="h-7 w-52 text-xs"
                        aria-label={t("settings.mqtt.commandTopic")}
                        value={effectiveTopic}
                        onChange={(e) =>
                          setTopicOverrides((m) => ({ ...m, [item.origin]: e.target.value }))
                        }
                      />
                      <Button
                        type="button"
                        size="sm"
                        variant={alreadyAdded ? "secondary" : "outline"}
                        disabled={alreadyAdded || !effectiveTopic.trim()}
                        onClick={() => addDiscoveredLight(item)}
                      >
                        {alreadyAdded ? t("settings.mqtt.added") : t("settings.mqtt.addDiscovered")}
                      </Button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        <Separator />

        <div className="flex flex-col gap-3">
          <div>
            <h4 className="text-sm font-medium">{t("settings.mqtt.addedLightsTitle")}</h4>
            <p className="text-xs text-muted-foreground">{t("settings.mqtt.lightsDescription")}</p>
          </div>

          {draft.lights.length === 0 ? (
            <p className="rounded-lg border border-dashed p-4 text-center text-xs text-muted-foreground">
              {t("settings.mqtt.noLights")}
            </p>
          ) : (
            <div className="flex flex-col gap-3">
              {draft.lights.map((light, idx) => (
                <div
                  key={light.id || idx}
                  className={`flex flex-col gap-3 rounded-lg border p-3 ${!isConnected || !light.enabled ? "opacity-75" : ""}`}
                >
                  <div className="grid gap-2 sm:grid-cols-[auto_1fr_12rem_5.5rem_auto] sm:items-end">
                    <div className="flex flex-col items-start gap-1 pb-1">
                      <Label htmlFor={`light-enabled-${idx}`} className="text-xs">
                        {t("settings.mqtt.lightEnabled")}
                      </Label>
                      <Switch
                        id={`light-enabled-${idx}`}
                        disabled={!isConnected || saving}
                        checked={light.enabled}
                        onCheckedChange={(checked) => toggleLightEnabled(idx, checked)}
                      />
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor={`light-name-${idx}`} className="text-xs">
                        {t("settings.mqtt.lightName")}
                      </Label>
                      <Input
                        id={`light-name-${idx}`}
                        disabled={!isConnected}
                        placeholder={t("settings.mqtt.lightNamePlaceholder")}
                        value={light.name}
                        onChange={(e) => updateLight(idx, { name: e.target.value })}
                      />
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor={`light-preset-${idx}`} className="text-xs">
                        {t("settings.mqtt.lightPreset")}
                      </Label>
                      <Select
                        disabled={!isConnected}
                        items={presetLabels}
                        value={light.preset}
                        onValueChange={(v) => v && updateLight(idx, { preset: v as MqttLightPreset })}
                      >
                        <SelectTrigger id={`light-preset-${idx}`} className="w-full">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          {(Object.keys(presetLabels) as MqttLightPreset[]).map((k) => (
                            <SelectItem key={k} value={k}>
                              {presetLabels[k]}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor={`light-hz-${idx}`} className="text-xs">
                        {t("settings.mqtt.maxHz")}
                      </Label>
                      <Input
                        id={`light-hz-${idx}`}
                        type="number"
                        min={1}
                        max={60}
                        disabled={!isConnected}
                        className="tabular-nums"
                        value={light.max_hz}
                        onChange={(e) =>
                          updateLight(idx, {
                            max_hz: Math.max(1, Math.min(60, Number(e.target.value) || 10)),
                          })
                        }
                      />
                    </div>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      aria-label={t("settings.mqtt.removeLight")}
                      onClick={() => removeLight(idx)}
                    >
                      <Trash2 className="size-4" />
                    </Button>
                  </div>

                  <div className="grid gap-2 sm:grid-cols-2">
                    <div className="flex flex-col gap-1">
                      <Label htmlFor={`light-cmd-${idx}`} className="text-xs">
                        {t("settings.mqtt.commandTopic")}
                      </Label>
                      <Input
                        id={`light-cmd-${idx}`}
                        disabled={!isConnected}
                        placeholder={
                          light.preset === "wled"
                            ? "wled/desk/api"
                            : light.preset === "tasmota"
                              ? "cmnd/tasmota_rgb/Color"
                              : "zigbee2mqtt/desk_bulb/set"
                        }
                        value={light.command_topic}
                        onChange={(e) => updateLight(idx, { command_topic: e.target.value })}
                      />
                    </div>
                    <div className="flex flex-col gap-1">
                      <Label htmlFor={`light-state-${idx}`} className="text-xs">
                        {t("settings.mqtt.stateTopic")}
                      </Label>
                      <Input
                        id={`light-state-${idx}`}
                        disabled={!isConnected}
                        placeholder={t("settings.mqtt.optional")}
                        value={light.state_topic ?? ""}
                        onChange={(e) => updateLight(idx, { state_topic: e.target.value })}
                      />
                    </div>
                  </div>

                  {light.preset === "generic_template" && (
                    <div className="flex flex-col gap-1">
                      <Label htmlFor={`light-tpl-${idx}`} className="text-xs">
                        {t("settings.mqtt.payloadTemplate")}
                      </Label>
                      <Input
                        id={`light-tpl-${idx}`}
                        disabled={!isConnected}
                        placeholder={DEFAULT_TEMPLATE}
                        value={light.payload_template ?? ""}
                        onChange={(e) => updateLight(idx, { payload_template: e.target.value })}
                      />
                    </div>
                  )}
                </div>
              ))}
            </div>
          )}

          <div className="flex justify-end">
            <Button
              type="button"
              size="sm"
              disabled={!loaded || saving}
              onClick={() => void saveConfig(draft)}
            >
              {saving && <Loader2 className="animate-spin" />}
              {t("settings.mqtt.saveLights")}
            </Button>
          </div>
        </div>
      </SectionCard>
    </div>
  );
}
