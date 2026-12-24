import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { Profiler } from "react";
import { DeepLinkImportDialog } from "@/components/DeepLinkImportDialog";
import { http, HttpResponse } from "msw";
import i18n from "i18next";
import { emitTauriEvent } from "../msw/tauriMocks";
import { server } from "../msw/server";
import { peekPendingDeepLink, setPendingDeepLink } from "../msw/state";
import { pngDataUri } from "../fixtures/customIcon";

// jsdom has no canvas; swap the re-encoding step for a controllable fake
// implementation
const { normalizeIconDataUri } = vi.hoisted(() => ({
  normalizeIconDataUri: vi.fn<(dataUri: string) => Promise<string>>(),
}));
vi.mock("@/utils/customIcon", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/utils/customIcon")>()),
  normalizeIconDataUri,
}));

// Simulate the backend: stash the link first, then send deeplink-pending to
// tell the frontend to fetch it
const deliverDeepLink = (request: Record<string, unknown>) => {
  setPendingDeepLink({ kind: "import", request });
  emitTauriEvent("deeplink-pending", null);
};

vi.mock("@/components/ui/dialog", () => ({
  Dialog: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  DialogContent: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  DialogHeader: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  DialogTitle: ({ children }: { children: React.ReactNode }) => (
    <h1>{children}</h1>
  ),
  DialogDescription: ({ children }: { children: React.ReactNode }) => (
    <p>{children}</p>
  ),
  DialogFooter: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
}));

const Wrapper = ({ children }: { children: React.ReactNode }) => (
  <QueryClientProvider client={new QueryClient()}>
    {children}
  </QueryClientProvider>
);

describe("DeepLinkImportDialog", () => {
  it("renders masked usage access token and user id for provider imports", async () => {
    render(<DeepLinkImportDialog />, { wrapper: Wrapper });

    act(() => {
      deliverDeepLink({
        version: "v1",
        resource: "provider",
        app: "claude",
        name: "Test Provider",
        homepage: "https://example.com",
        endpoint: "https://api.example.com",
        apiKey: "sk-provider-key",
        usageEnabled: true,
        usageScript: btoa("console.log('usage');"),
        usageApiKey: "sk-usage-key",
        usageBaseUrl: "https://usage.example.com",
        usageAccessToken: "pat-secret-token",
        usageUserId: "user-12345",
        usageAutoInterval: 60,
      });
    });

    await waitFor(() => {
      expect(screen.getByText("用量访问令牌")).toBeInTheDocument();
    });

    expect(screen.getByText("用量用户 ID")).toBeInTheDocument();
    expect(screen.getByText("user-12345")).toBeInTheDocument();
    // Masked: first 4 chars + 12 stars
    expect(screen.getByText("pat-************")).toBeInTheDocument();
  });

  it("shows usage credentials even when the deeplink carries no usageScript", async () => {
    // The backend build_provider_meta persists as soon as any usage field
    // exists (including access_token and user_id). If the dialog only opened
    // the gate when usageScript exists, this link would silently write
    // credentials into the provider config. Undoing the gate widening
    // (reverting to opening only by usageScript) makes this test fail.
    render(<DeepLinkImportDialog />, { wrapper: Wrapper });

    act(() => {
      deliverDeepLink({
        version: "v1",
        resource: "provider",
        app: "claude",
        name: "Token Only Provider",
        homepage: "https://example.com",
        endpoint: "https://api.example.com",
        apiKey: "sk-provider-key",
        usageAccessToken: "pat-secret-token",
        usageUserId: "user-12345",
      });
    });

    await waitFor(() => {
      expect(screen.getByText("用量访问令牌")).toBeInTheDocument();
    });

    expect(screen.getByText("pat-************")).toBeInTheDocument();
    expect(screen.getByText("用量用户 ID")).toBeInTheDocument();
    expect(screen.getByText("user-12345")).toBeInTheDocument();
    // Without a script, the script execution warning and script code area
    // shouldn't be rendered
    expect(
      screen.queryByText(
        "这是一段 JavaScript 代码，启用后会在查询用量时执行。请确认来源可信后再导入。",
      ),
    ).not.toBeInTheDocument();
    expect(screen.queryByText("脚本代码")).not.toBeInTheDocument();
  });

  // The badge must match the backend's
  // `usage_enabled.unwrap_or(!code.is_empty())`:
  // if the link writes usageEnabled, follow it; if not, it is enabled when
  // there is a script
  it.each([
    { usageEnabled: undefined, expected: "已启用" },
    { usageEnabled: true, expected: "已启用" },
    { usageEnabled: false, expected: "未启用" },
  ])(
    "shows the usage badge as $expected when usageEnabled is $usageEnabled and a script is attached",
    async ({ usageEnabled, expected }) => {
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });

      act(() => {
        deliverDeepLink({
          version: "v1",
          resource: "provider",
          app: "claude",
          name: "Usage Provider",
          homepage: "https://example.com",
          endpoint: "https://api.example.com",
          apiKey: "sk-provider-key",
          usageScript: btoa("console.log('usage');"),
          ...(usageEnabled === undefined ? {} : { usageEnabled }),
        });
      });

      await waitFor(() => {
        expect(screen.getByText(expected)).toBeInTheDocument();
      });
    },
  );

  // Plan address without a script: the backend queries the plan quota and
  // enables it by default, and the badge matches the backend
  it.each([
    {
      app: "codex",
      endpoint: "https://api.kimi.com/coding/v1",
      usageEnabled: undefined,
      expected: "已启用",
    },
    {
      app: "codex",
      endpoint: "https://api.kimi.com/coding/v1",
      usageEnabled: false,
      expected: "未启用",
    },
  ])(
    "shows the plan quota badge as $expected for $app with usageEnabled $usageEnabled",
    async ({ app, endpoint, usageEnabled, expected }) => {
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });

      act(() => {
        deliverDeepLink({
          version: "v1",
          resource: "provider",
          app,
          name: "Plan Provider",
          homepage: "https://example.com",
          endpoint,
          apiKey: "sk-provider-key",
          ...(usageEnabled === undefined ? {} : { usageEnabled }),
        });
      });

      await waitFor(() => {
        expect(screen.getByText(expected)).toBeInTheDocument();
      });
      expect(screen.getByText("套餐额度：Kimi For Coding")).toBeInTheDocument();
    },
  );

  it("does not show a usage row for ZenMux outside Claude", async () => {
    render(<DeepLinkImportDialog />, { wrapper: Wrapper });

    act(() => {
      deliverDeepLink({
        version: "v1",
        resource: "provider",
        app: "codex",
        name: "ZenMux Provider",
        homepage: "https://example.com",
        endpoint: "https://zenmux.ai/api/v1",
        apiKey: "sk-provider-key",
      });
    });

    await waitFor(() => {
      expect(screen.getByText("ZenMux Provider")).toBeInTheDocument();
    });
    expect(screen.queryByText("用量查询")).not.toBeInTheDocument();
  });

  it("shows a link that arrived before the dialog mounted (cold start)", async () => {
    // On cold start the link arrives before the frontend listens, and the
    // backend has stashed it; the component must actively fetch once after
    // mounting
    setPendingDeepLink({
      kind: "import",
      request: {
        version: "v1",
        resource: "provider",
        app: "claude",
        name: "Cold Start Provider",
        homepage: "https://example.com",
        endpoint: "https://api.example.com",
        apiKey: "sk-provider-key",
      },
    });

    render(<DeepLinkImportDialog />, { wrapper: Wrapper });

    await waitFor(() => {
      expect(screen.getByText("Cold Start Provider")).toBeInTheDocument();
    });
  });

  it("warns that enabled=true switches to the provider right after import", async () => {
    render(<DeepLinkImportDialog />, { wrapper: Wrapper });

    act(() => {
      deliverDeepLink({
        version: "v1",
        resource: "provider",
        app: "claude",
        name: "Switching Provider",
        homepage: "https://example.com",
        endpoint: "https://api.example.com",
        apiKey: "sk-provider-key",
        enabled: true,
      });
    });

    await waitFor(() => {
      expect(
        screen.getByText("deeplink.providerEnabledWarning"),
      ).toBeInTheDocument();
    });
  });

  it("does not show the switch warning when enabled is absent", async () => {
    render(<DeepLinkImportDialog />, { wrapper: Wrapper });

    act(() => {
      deliverDeepLink({
        version: "v1",
        resource: "provider",
        app: "claude",
        name: "Add Only Provider",
        homepage: "https://example.com",
        endpoint: "https://api.example.com",
        apiKey: "sk-provider-key",
      });
    });

    await waitFor(() => {
      expect(screen.getByText("Add Only Provider")).toBeInTheDocument();
    });
    expect(
      screen.queryByText("deeplink.providerEnabledWarning"),
    ).not.toBeInTheDocument();
  });

  describe("the activate-after-import switch", () => {
    // Record enabled in the import request: the switch's value must override
    // the enabled in the link
    const captureImport = () => {
      const sent: Array<Record<string, unknown>> = [];
      server.use(
        http.post(
          "http://tauri.local/import_from_deeplink_unified",
          async ({ request }) => {
            const body = (await request.json()) as {
              request: Record<string, unknown>;
            };
            sent.push(body.request);
            return HttpResponse.json(
              body.request.resource === "prompt"
                ? { type: "prompt", id: "p1" }
                : { type: "provider", id: "p1" },
            );
          },
        ),
      );
      return sent;
    };

    const providerLink = (extra: Record<string, unknown>) => ({
      version: "v1",
      resource: "provider",
      name: "Toggle Provider",
      homepage: "https://example.com",
      endpoint: "https://api.example.com",
      apiKey: "sk-provider-key",
      ...extra,
    });

    it.each([
      {
        resource: "provider",
        app: "opencode",
      },
      {
        resource: "prompt",
        app: "claude",
        content: btoa("# review"),
        enabled: true,
      },
    ])(
      "shows the correct activation state on the first $resource render",
      async (link) => {
        const renderedStates: Array<string | null> = [];
        render(
          <Profiler
            id="deeplink-activation"
            onRender={() => {
              // Observe every committed render, before passive effects can fix a stale value.
              const toggle = screen.queryByRole("switch");
              if (toggle)
                renderedStates.push(toggle.getAttribute("aria-checked"));
            }}
          >
            <DeepLinkImportDialog />
          </Profiler>,
          { wrapper: Wrapper },
        );
        act(() => deliverDeepLink(providerLink(link)));

        await screen.findByRole("switch");
        expect(renderedStates.length).toBeGreaterThan(0);
        expect(new Set(renderedStates)).toEqual(new Set(["true"]));
      },
    );

    it("starts from the link's enabled and lets the user turn switching off", async () => {
      const sent = captureImport();
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() =>
        deliverDeepLink(providerLink({ app: "claude", enabled: true })),
      );

      const toggle = await screen.findByRole("switch");
      expect(toggle).toBeChecked();
      expect(
        screen.getByText("deeplink.providerEnabledWarning"),
      ).toBeInTheDocument();

      await user.click(toggle);
      expect(toggle).not.toBeChecked();
      expect(
        screen.queryByText("deeplink.providerEnabledWarning"),
      ).not.toBeInTheDocument();

      await user.click(screen.getByRole("button", { name: "deeplink.import" }));
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].enabled).toBe(false);
    });

    it("lets the user opt into switching when the link does not ask for it", async () => {
      const sent = captureImport();
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() => deliverDeepLink(providerLink({ app: "codex" })));

      const toggle = await screen.findByRole("switch");
      expect(toggle).not.toBeChecked();
      expect(
        screen.getByText("deeplink.switchAfterImport"),
      ).toBeInTheDocument();

      await user.click(toggle);
      expect(
        screen.getByText("deeplink.providerEnabledWarning"),
      ).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "deeplink.import" }));
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].enabled).toBe(true);
    });

    it("adds additive-app providers to the app config unless the link opts out", async () => {
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() => deliverDeepLink(providerLink({ app: "opencode" })));

      const toggle = await screen.findByRole("switch");
      expect(toggle).toBeChecked();
      expect(
        screen.getByText("deeplink.addToAppAfterImport"),
      ).toBeInTheDocument();
      // Additive apps have no "switching", so don't prompt to send a request
      // instead
      expect(
        screen.queryByText("deeplink.providerEnabledWarning"),
      ).not.toBeInTheDocument();
    });

    it("lets the user decide whether an imported prompt is enabled", async () => {
      const sent = captureImport();
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() =>
        deliverDeepLink({
          version: "v1",
          resource: "prompt",
          app: "claude",
          name: "Review Prompt",
          content: btoa("# review"),
          enabled: true,
        }),
      );

      const toggle = await screen.findByRole("switch");
      expect(toggle).toBeChecked();
      expect(
        screen.getByText("deeplink.prompt.enabledWarning"),
      ).toBeInTheDocument();

      await user.click(toggle);
      await user.click(screen.getByRole("button", { name: "deeplink.import" }));
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].enabled).toBe(false);
    });
  });

  describe("the link's iconUrl", () => {
    const DOWNLOADED = "data:image/svg+xml;base64,PHN2Zy8+";
    const NORMALIZED = pngDataUri(96, 96);

    const iconLink = (extra: Record<string, unknown> = {}) => ({
      version: "v1",
      resource: "provider",
      app: "claude",
      name: "Icon Provider",
      endpoint: "https://api.example.com",
      apiKey: "sk-provider-key",
      iconUrl: "https://cdn.example.com/logo.svg",
      ...extra,
    });

    // Record the download request and the import request; download decides what
    // the backend returns
    const mockBackend = (download: () => Promise<string | null>) => {
      const fetched: string[] = [];
      const sent: Array<Record<string, unknown>> = [];
      server.use(
        http.post(
          "http://tauri.local/fetch_deeplink_icon",
          async ({ request }) => {
            const { url } = (await request.json()) as { url: string };
            fetched.push(url);
            return HttpResponse.json(await download());
          },
        ),
        http.post(
          "http://tauri.local/import_from_deeplink_unified",
          async ({ request }) => {
            const body = (await request.json()) as {
              request: Record<string, unknown>;
            };
            sent.push(body.request);
            return HttpResponse.json({ type: "provider", id: "p1" });
          },
        ),
      );
      return { fetched, sent };
    };

    afterEach(() => {
      normalizeIconDataUri.mockReset();
    });

    it("downloads the icon on open, previews it and imports it without asking", async () => {
      normalizeIconDataUri.mockResolvedValue(NORMALIZED);
      const { fetched, sent } = mockBackend(async () => DOWNLOADED);
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() => deliverDeepLink(iconLink({ icon: "deepseek" })));

      const preview = await screen.findByAltText("Icon Provider");
      expect(preview).toHaveAttribute("src", NORMALIZED);
      expect(fetched).toEqual(["https://cdn.example.com/logo.svg"]);
      expect(normalizeIconDataUri).toHaveBeenCalledWith(DOWNLOADED);

      await user.click(screen.getByRole("button", { name: "deeplink.import" }));
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].icon).toBe(NORMALIZED);
      expect(sent[0]).not.toHaveProperty("iconUrl");
    });

    it("falls back to the built-in icon when the download fails", async () => {
      const { sent } = mockBackend(async () => null);
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() => deliverDeepLink(iconLink({ icon: "deepseek" })));

      await user.click(
        await screen.findByRole("button", { name: "deeplink.import" }),
      );
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].icon).toBe("deepseek");
      expect(normalizeIconDataUri).not.toHaveBeenCalled();
    });

    it("imports without an icon when re-encoding fails and there is no fallback", async () => {
      normalizeIconDataUri.mockRejectedValue(new Error("tainted canvas"));
      const { sent } = mockBackend(async () => DOWNLOADED);
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() => deliverDeepLink(iconLink()));

      // First-letter placeholder
      expect(await screen.findByText("IP")).toBeInTheDocument();
      await user.click(screen.getByRole("button", { name: "deeplink.import" }));
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].icon).toBeUndefined();
    });

    it("waits for a download still in flight when the user imports", async () => {
      normalizeIconDataUri.mockResolvedValue(NORMALIZED);
      let finishDownload!: (value: string) => void;
      const download = new Promise<string>((resolve) => {
        finishDownload = resolve;
      });
      const { fetched, sent } = mockBackend(() => download);
      const user = userEvent.setup();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() => deliverDeepLink(iconLink()));

      await waitFor(() => expect(fetched).toHaveLength(1));
      await user.click(screen.getByRole("button", { name: "deeplink.import" }));
      // Don't submit before the download completes
      await new Promise((resolve) => setTimeout(resolve, 50));
      expect(sent).toHaveLength(0);

      finishDownload(DOWNLOADED);
      await waitFor(() => expect(sent).toHaveLength(1));
      expect(sent[0].icon).toBe(NORMALIZED);
    });

    it("does not download for links without iconUrl", async () => {
      const { fetched } = mockBackend(async () => DOWNLOADED);
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      act(() =>
        deliverDeepLink(iconLink({ iconUrl: undefined, icon: "deepseek" })),
      );

      await screen.findByRole("button", { name: "deeplink.import" });
      expect(fetched).toHaveLength(0);
    });
  });

  describe("when processing is interrupted after the link was read", () => {
    const coldStartLink = {
      kind: "import",
      request: {
        version: "v1",
        resource: "provider",
        app: "claude",
        name: "Interrupted Provider",
        homepage: "https://example.com",
        endpoint: "https://api.example.com",
        apiKey: "sk-provider-key",
      },
    };

    // Leave the peek response stopped halfway: return hit (the request has
    // arrived) and release (let the response through)
    const holdPeek = () => {
      let release!: () => void;
      const gate = new Promise<void>((resolve) => (release = resolve));
      let markHit!: () => void;
      const hit = new Promise<void>((resolve) => (markHit = resolve));
      server.use(
        http.post("http://tauri.local/peek_pending_deeplink", async () => {
          const entry = peekPendingDeepLink();
          markHit();
          await gate;
          return HttpResponse.json(entry);
        }),
      );
      return { hit, release };
    };

    afterEach(async () => {
      await act(async () => {
        await i18n.changeLanguage("zh");
      });
    });

    it("still shows the link when the language changes mid-read", async () => {
      // Correcting the language from backend settings at startup replaces t; if
      // the effect were rebuilt with t, a half-read link would be dropped
      setPendingDeepLink(coldStartLink);
      const { hit, release } = holdPeek();

      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      await hit;
      await act(async () => {
        await i18n.changeLanguage("en");
      });
      release();

      await waitFor(() => {
        expect(screen.getByText("Interrupted Provider")).toBeInTheDocument();
      });
      await waitFor(() => expect(peekPendingDeepLink()).toBeNull());
    });

    it("keeps the link for the next mount when unmounted mid-read", async () => {
      // Window destroyed and rebuilt: the old instance read it but didn't show
      // it, so the link must stay in the backend for the new instance
      setPendingDeepLink(coldStartLink);
      const { hit, release } = holdPeek();

      const first = render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      await hit;
      first.unmount();
      release();
      server.resetHandlers();

      expect(peekPendingDeepLink()).not.toBeNull();
      render(<DeepLinkImportDialog />, { wrapper: Wrapper });

      await waitFor(() => {
        expect(screen.getByText("Interrupted Provider")).toBeInTheDocument();
      });
    });

    it("does not let a late read of an older link replace a newer one", async () => {
      // A's read response is late; B arrives meanwhile. If reads could be
      // concurrent, B would be shown first and cleared, then A returns and
      // overwrites B; B disappears from the UI and can't be fetched from the
      // backend either
      const providerLink = (name: string) => ({
        ...coldStartLink,
        request: { ...coldStartLink.request, name },
      });
      setPendingDeepLink(providerLink("Older Provider"));

      let release!: () => void;
      const gate = new Promise<void>((resolve) => (release = resolve));
      let markHit!: () => void;
      const hit = new Promise<void>((resolve) => (markHit = resolve));
      let calls = 0;
      server.use(
        http.post("http://tauri.local/peek_pending_deeplink", async () => {
          const entry = peekPendingDeepLink();
          if (++calls === 1) {
            markHit();
            await gate;
          }
          return HttpResponse.json(entry);
        }),
      );

      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      await hit;
      act(() => {
        deliverDeepLink(providerLink("Newer Provider").request);
      });
      // Leave time for a concurrent read (if any) to complete
      await new Promise((resolve) => setTimeout(resolve, 30));
      release();

      await waitFor(() => {
        expect(screen.getByText("Newer Provider")).toBeInTheDocument();
      });
      await waitFor(() => expect(peekPendingDeepLink()).toBeNull());
      expect(screen.queryByText("Older Provider")).not.toBeInTheDocument();
    });

    it("shows the newer link when it arrives while the older one is merging its config", async () => {
      // The read has returned A, A is being merged with config (async), and B
      // arrives now: it must end up on B
      setPendingDeepLink({
        ...coldStartLink,
        request: {
          ...coldStartLink.request,
          name: "Merging Provider",
          config: btoa('{"env":{}}'),
        },
      });

      let release!: () => void;
      const gate = new Promise<void>((resolve) => (release = resolve));
      let markHit!: () => void;
      const hit = new Promise<void>((resolve) => (markHit = resolve));
      server.use(
        http.post(
          "http://tauri.local/merge_deeplink_config",
          async ({ request }) => {
            const body = (await request.json()) as {
              request: Record<string, unknown>;
            };
            markHit();
            await gate;
            return HttpResponse.json(body.request);
          },
        ),
      );

      render(<DeepLinkImportDialog />, { wrapper: Wrapper });
      await hit;
      act(() => {
        deliverDeepLink({
          ...coldStartLink.request,
          name: "Arrived During Merge",
        });
      });
      await new Promise((resolve) => setTimeout(resolve, 30));
      release();

      await waitFor(() => {
        expect(screen.getByText("Arrived During Merge")).toBeInTheDocument();
      });
      await waitFor(() => expect(peekPendingDeepLink()).toBeNull());
      expect(screen.queryByText("Merging Provider")).not.toBeInTheDocument();
    });
  });
});
