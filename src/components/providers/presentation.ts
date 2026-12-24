import type { TFunction } from "i18next";
import type { Provider } from "@/types";
import type { AppId } from "@/lib/api";
import type { AppMode } from "@/types/proxy";
import {
  isOfficialAccount,
  providerNeedsRouting,
  supportsFailover,
  supportsOfficialProxyTakeover,
} from "@/utils/providerCapabilities";

/**
 * How provider cards are drawn (v7): the mode color of the current one, status
 * text or button, badges. The list computes this from the app and the mode
 * being viewed and hands it to the card; the card itself no longer judges
 * modes.
 */
export type CardTone = "direct" | "route" | "stack" | "neutral";

export type ChipTone =
  | "outline"
  | "direct"
  | "route"
  | "stack"
  | "success"
  | "warning"
  | "danger";

export interface CardChip {
  key: string;
  label: string;
  tone: ChipTone;
  title?: string;
}

export interface CardMenuOption {
  key: string;
  label: string;
  detail?: string;
  onSelect: () => void;
}

/** An item in the "More" menu related to the current mode. */
export interface CardMenuItem {
  key: string;
  label: string;
  /** Reason it can't be clicked: still listed, with the reason written below the name */
  disabledReason?: string;
  onSelect: () => void;
}

export interface CardButton {
  key: string;
  label: string;
  onClick: () => void;
  /** Reason it can't be clicked: the button is still drawn, with the reason on the button's info card */
  disabledReason?: string;
  /** Click to pick one (OpenClaw's "Set as default ▾" picks the default model) */
  menu?: { title: string; options: CardMenuOption[] };
}

export interface CardPresentation {
  /** The current one: mode-colored border + light background; neutral (gray background) only for the default of coexisting apps (OpenClaw default, Hermes current) */
  tone?: CardTone;
  /** The primary action slot becomes status text (In use / Routing / Current default / Added…) */
  status?: { label: string; dot: CardTone | "muted" };
  buttons: CardButton[];
  /** Action at the top of the "More" menu related to the current mode ("Set as default" on the aggregation page) */
  menuItems?: CardMenuItem[];
  chips: CardChip[];
  /** Fade the whole card a little (official subscriptions that can't be used in the current mode, Hermes managed) */
  dim?: boolean;
  /** Move up / down in the failover queue (sorting by keyboard too) */
  move?: { onUp?: () => void; onDown?: () => void };
  /** Show health status when in the queue and the routing service is running */
  showHealth?: boolean;
  /** Reason edit / delete is unavailable (the current one can't be deleted, Hermes managed ones can only be changed in the Web UI…) */
  editDisabledReason?: string;
  deleteDisabledReason?: string;
}

export interface ProviderSection {
  key: string;
  title?: string;
  help?: { title: string; body: string };
  emptyText?: string;
  items: { provider: Provider; presentation: CardPresentation }[];
}

/** Official subscriptions that can't be used with routing (Codex official accounts can, relying on the client's own login). */
export function blockedFromRouting(app: AppId, provider: Provider): boolean {
  return (
    isOfficialAccount(app, provider) &&
    !supportsOfficialProxyTakeover(app, provider)
  );
}

// ─── Switching apps (Claude Code / Codex / Gemini CLI / Grok Build)
// ──────────────

export interface SwitchModeInput {
  app: AppId;
  t: TFunction;
  providers: Provider[];
  active: AppMode;
  view: AppMode;
  directId: string | null;
  routeId: string | null;
  failoverOn: boolean;
  /** ids in the queue, by priority */
  queue: string[];
  /** Aggregation member list (including the default): id → number of published models */
  stackMembers: Map<string, number>;
  /** Reason routing is required (the note when hovering "Routing required") */
  routingReason: (provider: Provider) => string;
  serviceRunning: boolean;
  actions: {
    switchDirect: (provider: Provider) => void;
    needsRouteDialog: (provider: Provider) => void;
    exitAndUse: (provider: Provider) => void;
    routeTo: (provider: Provider) => void;
    queueAdd: (provider: Provider) => void;
    queueRemove: (provider: Provider) => void;
    queueMove: (provider: Provider, delta: -1 | 1) => void;
    stackAdd: (provider: Provider) => void;
    stackRemove: (provider: Provider) => void;
    stackSetDefault: (provider: Provider) => void;
  };
}

export function buildSwitchSections(input: SwitchModeInput): ProviderSection[] {
  const { t, active, directId, routeId } = input;
  // Backend is_referenced: the one the direct pointer points at, and the one
  // being routed in routing / aggregation mode, can't be deleted.
  // It must be marked whatever view is being looked at, otherwise the backend
  // rejects after confirmation and the confirmation dialog stays stuck
  const inUse = (id: string) =>
    id === directId || (active !== "direct" && id === routeId);
  const inUseReason = t("providerCard.reason.inUseCannotDelete");
  return buildSwitchSectionsByView(input).map((section) => ({
    ...section,
    items: section.items.map((item) =>
      inUse(item.provider.id)
        ? {
            ...item,
            presentation: {
              ...item.presentation,
              deleteDisabledReason: inUseReason,
            },
          }
        : item,
    ),
  }));
}

function buildSwitchSectionsByView(input: SwitchModeInput): ProviderSection[] {
  const {
    app,
    t,
    providers,
    active,
    view,
    directId,
    routeId,
    failoverOn,
    queue,
    stackMembers,
    actions,
  } = input;
  // Codex official cards bound to a managed account in early versions have no
  // category, recognize them by identity
  const official = (p: Provider) => isOfficialAccount(app, p);

  const chip = {
    official: (): CardChip => ({
      key: "official",
      label: t("providerCard.chip.official"),
      tone: "outline",
    }),
    needsRoute: (p: Provider): CardChip => ({
      key: "needsRoute",
      label: t("providerCard.chip.needsRoute"),
      tone: "outline",
      title: input.routingReason(p),
    }),
    // Only marked on the direct page: "Back to direct" there takes effect in
    // one step without naming anyone, so this is needed to see which provider
    // it lands on.
    // The routing page has no operation related to the direct one, so it isn't
    // marked
    directWhenDirect: (): CardChip => ({
      key: "direct",
      label: t("providerCard.chip.directWhenDirect"),
      tone: "direct",
      title: t("provider.directProviderHint"),
    }),
  };
  const base = (p: Provider) => {
    const chips: CardChip[] = [];
    if (official(p)) chips.push(chip.official());
    if (providerNeedsRouting(app, p)) chips.push(chip.needsRoute(p));
    return chips;
  };
  const officialOnly = (p: Provider) => (official(p) ? [chip.official()] : []);
  const blocked = (p: Provider, label: string, reason: string) => ({
    provider: p,
    presentation: {
      chips: officialOnly(p),
      dim: true,
      buttons: [
        {
          key: "blocked",
          label,
          onClick: () => undefined,
          disabledReason: reason,
        },
      ],
    } satisfies CardPresentation,
  });

  if (view === "direct") {
    return [
      {
        key: "all",
        items: providers.map((p) => {
          const chips = base(p);
          if (active === "direct") {
            if (p.id === directId) {
              return {
                provider: p,
                presentation: {
                  tone: "direct",
                  status: {
                    label: t("providerCard.status.inUse"),
                    dot: "direct",
                  },
                  chips,
                  buttons: [],
                },
              };
            }
            return {
              provider: p,
              presentation: {
                chips,
                buttons: [
                  {
                    key: "switch",
                    label: t("providerCard.action.switch"),
                    onClick: () =>
                      providerNeedsRouting(app, p)
                        ? actions.needsRouteDialog(p)
                        : actions.switchDirect(p),
                  },
                ],
              },
            };
          }
          // Actually routing / aggregating, viewing direct
          if (p.id === directId) chips.push(chip.directWhenDirect());
          return {
            provider: p,
            presentation: {
              chips,
              buttons: [
                {
                  key: "exitAndUse",
                  label: t("providerCard.action.backToDirectAndUse"),
                  onClick: () => actions.exitAndUse(p),
                  disabledReason: providerNeedsRouting(app, p)
                    ? t("providerCard.reason.needsRoute", {
                        reason: input.routingReason(p),
                      })
                    : undefined,
                },
              ],
            },
          };
        }),
      },
    ];
  }

  if (view === "route") {
    const noRoute = t("providerCard.reason.noRoute");
    if (active === "route" && !failoverOn) {
      return [
        {
          key: "all",
          items: providers.map((p) => {
            if (blockedFromRouting(app, p))
              return blocked(p, t("providerCard.action.routeHere"), noRoute);
            const chips = officialOnly(p);
            if (p.id === routeId) {
              return {
                provider: p,
                presentation: {
                  tone: "route",
                  status: {
                    label: t("providerCard.status.routing"),
                    dot: "route",
                  },
                  chips,
                  buttons: [],
                },
              };
            }
            return {
              provider: p,
              presentation: {
                chips,
                buttons: [
                  {
                    key: "routeHere",
                    label: t("providerCard.action.routeHere"),
                    onClick: () => actions.routeTo(p),
                  },
                ],
              },
            };
          }),
        },
      ];
    }

    if (active === "route") {
      // Failover is on: in queue + not in queue. P numbers and up/down moves
      // are computed on the full queue; `providers` may have been filtered by
      // search and only decides which cards to draw; "Routing" is the one
      // recorded by the backend (changes after a successful failover), not
      // necessarily the head of the queue
      const byId = new Map(providers.map((p) => [p.id, p]));
      const routing =
        routeId !== null && queue.includes(routeId) ? routeId : queue[0];
      const queueItems = queue.flatMap((id, index) => {
        const p = byId.get(id);
        if (!p) return [];
        const current = id === routing;
        return [
          {
            provider: p,
            presentation: {
              tone: current ? "route" : undefined,
              status: current
                ? {
                    label: t("providerCard.status.routing"),
                    dot: "route" as const,
                  }
                : undefined,
              chips: [
                {
                  key: "priority",
                  label: `P${index + 1}`,
                  tone: "outline" as const,
                },
              ],
              showHealth: input.serviceRunning,
              buttons: [
                {
                  key: "queueRemove",
                  label: t("providerCard.action.removeFromQueue"),
                  onClick: () => actions.queueRemove(p),
                },
              ],
              move: {
                onUp: index > 0 ? () => actions.queueMove(p, -1) : undefined,
                onDown:
                  index < queue.length - 1
                    ? () => actions.queueMove(p, 1)
                    : undefined,
              },
            } satisfies CardPresentation,
          },
        ];
      });
      const rest = providers
        .filter((p) => !queue.includes(p.id))
        .map((p) => {
          if (blockedFromRouting(app, p))
            return blocked(p, t("providerCard.action.addToQueue"), noRoute);
          // The Codex official account card can route, but the backend doesn't
          // let it into the queue (relies on the client's own login and can't
          // rotate with others)
          if (!supportsFailover(app, p))
            return blocked(
              p,
              t("providerCard.action.addToQueue"),
              t("providerCard.reason.noFailover"),
            );
          return {
            provider: p,
            presentation: {
              chips: officialOnly(p),
              buttons: [
                {
                  key: "queueAdd",
                  label: t("providerCard.action.addToQueue"),
                  onClick: () => actions.queueAdd(p),
                },
              ],
            } satisfies CardPresentation,
          };
        });
      return [
        {
          key: "queue",
          title: t("providerCard.section.queue", { count: queueItems.length }),
          help: {
            title: t("providerCard.section.queueHelpTitle"),
            body: t("providerCard.section.queueHelp"),
          },
          emptyText: t("providerCard.section.queueEmpty"),
          items: queueItems,
        },
        {
          key: "rest",
          title: t("providerCard.section.notInQueue", { count: rest.length }),
          items: rest,
        },
      ];
    }

    // Actually direct / aggregating, viewing routing: rows have no primary
    // action; only the notice bar's "Start routing" takes effect, and which
    // provider to route to is chosen in the confirmation dialog (preselecting
    // the last one, visible in the dialog, no longer marked on the card).
    // Official subscriptions that can't route have no button to hang the reason
    // on, so it hangs on the "Official" badge
    return [
      {
        key: "all",
        items: providers.map((p) => {
          if (blockedFromRouting(app, p))
            return {
              provider: p,
              presentation: {
                chips: [{ ...chip.official(), title: noRoute }],
                dim: true,
                buttons: [],
              } satisfies CardPresentation,
            };
          return {
            provider: p,
            presentation: {
              chips: officialOnly(p),
              buttons: [],
            } satisfies CardPresentation,
          };
        }),
      },
    ];
  }

  // view === "stack"
  const on = active === "stack";
  const defaultId = (() => {
    const candidate = on ? routeId : (routeId ?? directId);
    const p = providers.find((x) => x.id === candidate);
    return p && !blockedFromRouting(app, p) ? p.id : null;
  })();
  const defaultProvider = providers.find((p) => p.id === defaultId);
  // The primary action on a row is only adding / removing from the member list;
  // "Set as default" is in the "More" menu: once in aggregation it takes effect
  // immediately, and when direct it only records the choice (still changeable
  // in the switch confirmation dialog). Not clickable while routing: the
  // default and the routing target are the same pointer, so changing it would
  // change the route immediately
  const setDefaultItems = (p: Provider): CardMenuItem[] => [
    {
      key: "setDefault",
      label: t("providerCard.action.setDefault"),
      disabledReason:
        active === "route"
          ? t("providerCard.reason.defaultWhileRouting")
          : undefined,
      onSelect: () => actions.stackSetDefault(p),
    },
  ];
  const memberIds = providers
    .filter((p) => p.id !== defaultId && stackMembers.has(p.id))
    .map((p) => p.id);
  const modelsChip = (p: Provider): CardChip => {
    // Science's official card has no model table of its own: models are
    // delivered by Anthropic according to the subscription
    if (app === "claude-science" && p.id === "claude-science-official") {
      return {
        key: "models",
        label: t("providerCard.chip.subscriptionModels"),
        tone: "outline",
      };
    }
    const count = stackMembers.get(p.id) ?? 0;
    return count > 0
      ? {
          key: "models",
          label: t("providerCard.chip.models", { count }),
          tone: "outline",
        }
      : {
          key: "models",
          label: t("providerCard.chip.noModels"),
          tone: "warning",
          title: t("provider.stackBadgeNoModels"),
        };
  };

  const defaultItems = defaultProvider
    ? [
        {
          provider: defaultProvider,
          presentation: {
            tone: on ? ("stack" as const) : undefined,
            status: on
              ? {
                  label: t("providerCard.status.currentDefault"),
                  dot: "stack" as const,
                }
              : {
                  label: t("providerCard.status.defaultAfterSwitch"),
                  dot: "muted" as const,
                },
            chips: [
              {
                key: "default",
                label: t("providerCard.chip.default"),
                tone: on ? ("outline" as const) : ("stack" as const),
              },
              ...officialOnly(defaultProvider),
            ],
            buttons: [],
          } satisfies CardPresentation,
        },
      ]
    : [];

  const memberItems = memberIds.map((id) => {
    const p = providers.find((x) => x.id === id)!;
    return {
      provider: p,
      presentation: {
        chips: [modelsChip(p)],
        menuItems: setDefaultItems(p),
        buttons: [
          {
            key: "remove",
            label: t("providerCard.action.remove"),
            onClick: () => actions.stackRemove(p),
          },
        ],
      } satisfies CardPresentation,
    };
  });

  const availItems = providers
    .filter((p) => p.id !== defaultId && !memberIds.includes(p.id))
    .map((p) => {
      // Science's official card joins the aggregation: Claude models then
      // stay on the subscription next to the providers' models.
      const scienceOfficial =
        app === "claude-science" && p.id === "claude-science-official";
      if (!scienceOfficial && blockedFromRouting(app, p)) {
        return blocked(
          p,
          t("providerCard.action.add"),
          t("providerCard.reason.noStack"),
        );
      }
      if (official(p) && !scienceOfficial) {
        return {
          provider: p,
          presentation: {
            chips: [chip.official()],
            menuItems: setDefaultItems(p),
            buttons: [
              {
                key: "add",
                label: t("providerCard.action.add"),
                onClick: () => undefined,
                disabledReason: t("providerCard.reason.officialStack"),
              },
            ],
          } satisfies CardPresentation,
        };
      }
      return {
        provider: p,
        presentation: {
          chips: providerNeedsRouting(app, p) ? [chip.needsRoute(p)] : [],
          // Ones not yet added can be set as default directly too: the backend
          // adds the default one to the member list along with it
          menuItems: setDefaultItems(p),
          buttons: [
            {
              key: "add",
              label: t("providerCard.action.add"),
              onClick: () => actions.stackAdd(p),
            },
          ],
        } satisfies CardPresentation,
      };
    });

  return [
    {
      key: "default",
      title: on
        ? t("providerCard.section.stackDefault")
        : t("providerCard.section.stackDefaultAfterSwitch"),
      help: {
        title: t("providerCard.section.stackDefault"),
        body: t("providerCard.section.stackDefaultHelp"),
      },
      emptyText: t("providerCard.section.stackNoDefault"),
      items: defaultItems,
    },
    {
      key: "members",
      title: t("providerCard.section.added", { count: memberItems.length }),
      emptyText: t("providerCard.section.stackEmpty"),
      items: memberItems,
    },
    {
      key: "available",
      title: t("providerCard.section.available", { count: availItems.length }),
      items: availItems,
    },
  ];
}

// ─── Claude Desktop ─────────────────────────────────────────────────────────

export function buildDesktopSections({
  t,
  providers,
  currentId,
  onSwitch,
}: {
  t: TFunction;
  providers: Provider[];
  currentId: string;
  onSwitch: (provider: Provider) => void;
}): ProviderSection[] {
  return [
    {
      key: "all",
      items: providers.map((p) => {
        const mapping = providerNeedsRouting("claude-desktop", p);
        const chips: CardChip[] = [];
        if (isOfficialAccount("claude-desktop", p)) {
          chips.push({
            key: "official",
            label: t("providerCard.chip.official"),
            tone: "outline",
          });
        }
        const current = p.id === currentId;
        chips.push(
          mapping
            ? {
                key: "mapping",
                label: t("providerCard.chip.mapping"),
                tone: current ? "outline" : "route",
              }
            : {
                key: "direct",
                label: t("providerCard.chip.direct"),
                tone: current ? "outline" : "direct",
              },
        );
        if (current) {
          return {
            provider: p,
            presentation: {
              tone: mapping ? "route" : "direct",
              status: {
                label: t("providerCard.status.inUse"),
                dot: mapping ? "route" : "direct",
              },
              chips,
              buttons: [],
              deleteDisabledReason: t("providerCard.reason.inUseCannotDelete"),
            },
          };
        }
        return {
          provider: p,
          presentation: {
            chips,
            buttons: [
              {
                key: "switch",
                label: t("providerCard.action.switch"),
                onClick: () => onSwitch(p),
              },
            ],
          },
        };
      }),
    },
  ];
}

// ─── Coexisting apps (OpenCode / OpenClaw / Hermes / Pi / MiniMax Code)
// ───────────

export interface AdditiveInput {
  app: AppId;
  t: TFunction;
  providers: Provider[];
  isInConfig: (provider: Provider) => boolean;
  /** OpenCode: the currently enabled OMO / OMO Slim */
  currentOmoId?: string | null;
  currentOmoSlimId?: string | null;
  /** OpenClaw: which provider the default model belongs to, and its model name */
  openclawDefault?: { providerId: string; model: string } | null;
  /** OpenClaw: the selectable models of each provider */
  openclawModels?: (provider: Provider) => { id: string; name?: string }[];
  /** Hermes: the provider model.provider points to */
  hermesCurrentId?: string | null;
  isHermesManaged?: (provider: Provider) => boolean;
  /** Pi: nothing can be changed when the current config can't be read */
  piStateUnavailable?: boolean;
  actions: {
    add: (provider: Provider) => void;
    remove: (provider: Provider) => void;
    disableOmo: (provider: Provider) => void;
    setDefault: (provider: Provider, modelId?: string) => void;
  };
}

export function buildAdditiveSections(input: AdditiveInput): ProviderSection[] {
  const { app, t, providers, actions } = input;
  const added: ProviderSection["items"] = [];
  const available: ProviderSection["items"] = [];
  const piBlocked =
    app === "pi" && input.piStateUnavailable
      ? t("pi.current.stateUnavailableHint")
      : undefined;

  for (const p of providers) {
    const chips: CardChip[] = [];
    const isOmo = p.category === "omo";
    const isOmoSlim = p.category === "omo-slim";
    if (isOmo) chips.push({ key: "omo", label: "OMO", tone: "outline" });
    if (isOmoSlim) chips.push({ key: "slim", label: "Slim", tone: "outline" });

    // OMO / Slim: plugin configs, only one enabled at a time
    if (isOmo || isOmoSlim) {
      const enabled = isOmo
        ? p.id === input.currentOmoId
        : p.id === input.currentOmoSlimId;
      if (enabled) {
        // The group title already says "Added" and the button is "Disable", so
        // the card doesn't repeat the status
        added.push({
          provider: p,
          presentation: {
            chips,
            buttons: [
              {
                key: "disable",
                label: t("providerCard.action.disable"),
                onClick: () => actions.disableOmo(p),
              },
            ],
          },
        });
      } else {
        available.push({
          provider: p,
          presentation: {
            chips,
            buttons: [
              {
                key: "enable",
                label: t("providerCard.action.enable"),
                onClick: () => actions.add(p),
              },
            ],
          },
        });
      }
      continue;
    }

    const managed = app === "hermes" && (input.isHermesManaged?.(p) ?? false);
    if (managed) {
      chips.push({
        key: "managed",
        label: t("providerCard.chip.hermesManaged"),
        tone: "outline",
        title: t("provider.managedByHermesHint"),
      });
    }
    const readOnlyReason = managed
      ? t("provider.managedByHermesHint")
      : undefined;

    if (!input.isInConfig(p)) {
      available.push({
        provider: p,
        presentation: {
          chips,
          dim: managed,
          editDisabledReason: readOnlyReason,
          deleteDisabledReason: readOnlyReason ?? piBlocked,
          buttons: [
            {
              key: "add",
              label:
                app === "pi"
                  ? t("providerCard.action.enable")
                  : t("providerCard.action.add"),
              onClick: () => actions.add(p),
              disabledReason: piBlocked,
            },
          ],
        },
      });
      continue;
    }

    // Added: white background, no "● Added" (the group title and "Remove"
    // already make it clear); gray background only for the default one
    const buttons: CardButton[] = [];
    let status: CardPresentation["status"];
    let isDefault = false;
    let removeReason: string | undefined = piBlocked;

    if (app === "openclaw") {
      isDefault = input.openclawDefault?.providerId === p.id;
      if (isDefault) {
        status = { label: t("providerCard.status.default"), dot: "muted" };
        chips.push({
          key: "defaultModel",
          label: t("providerCard.chip.defaultModel", {
            model: input.openclawDefault?.model ?? "",
          }),
          tone: "outline",
        });
        removeReason = t("providerCard.reason.defaultCannotRemove");
      } else {
        const models = input.openclawModels?.(p) ?? [];
        buttons.push({
          key: "setDefault",
          label: t("providerCard.action.setDefault"),
          onClick: () => actions.setDefault(p, models[0]?.id),
          menu:
            models.length > 1
              ? {
                  title: t("openclaw.selectDefaultModel"),
                  options: models.map((model) => ({
                    key: model.id,
                    label: model.name?.trim() || model.id,
                    detail:
                      model.name?.trim() && model.name.trim() !== model.id
                        ? model.id
                        : undefined,
                    onSelect: () => actions.setDefault(p, model.id),
                  })),
                }
              : undefined,
        });
      }
    }

    if (app === "hermes") {
      if (p.id === input.hermesCurrentId) {
        isDefault = true;
        status = { label: t("providerCard.status.current"), dot: "muted" };
        removeReason = t("providerCard.reason.currentCannotRemove");
      } else {
        buttons.push({
          key: "use",
          label: t("providerCard.action.enable"),
          onClick: () => actions.setDefault(p),
          disabledReason: readOnlyReason,
        });
      }
    }

    buttons.push({
      key: "remove",
      label: t("providerCard.action.remove"),
      onClick: () => actions.remove(p),
      disabledReason: removeReason ?? readOnlyReason,
    });

    added.push({
      provider: p,
      presentation: {
        tone: isDefault ? "neutral" : undefined,
        status,
        chips,
        dim: managed,
        editDisabledReason: readOnlyReason,
        deleteDisabledReason: readOnlyReason ?? piBlocked,
        buttons,
      },
    });
  }

  return [
    {
      key: "added",
      title: t("providerCard.section.added", { count: added.length }),
      help: {
        title: t("providerCard.section.addedHelpTitle"),
        body: t("providerCard.section.addedHelp", {
          app: t(`apps.${app}`),
        }),
      },
      emptyText: t("providerCard.section.addedEmpty"),
      items: added,
    },
    {
      key: "available",
      title: t("providerCard.section.available", { count: available.length }),
      items: available,
    },
  ];
}
