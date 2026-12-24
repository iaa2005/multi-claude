import i18n from "i18next";
import { initReactI18next } from "react-i18next";

import en from "./locales/en.json";
import ja from "./locales/ja.json";
import ru from "./locales/ru.json";
import tr from "./locales/tr.json";
import zh from "./locales/zh.json";
import zhTW from "./locales/zh-TW.json";

type Language = "zh" | "zh-TW" | "en" | "ja" | "tr" | "ru";

const DEFAULT_LANGUAGE: Language = "zh";

const isLanguage = (value: unknown): value is Language =>
  value === "zh" ||
  value === "zh-TW" ||
  value === "en" ||
  value === "ja" ||
  value === "tr" ||
  value === "ru";

const getInitialLanguage = (): Language => {
  if (typeof window !== "undefined") {
    try {
      const stored = window.localStorage.getItem("language");
      if (isLanguage(stored)) {
        return stored;
      }
    } catch (error) {
      console.warn("[i18n] Failed to read stored language preference", error);
    }
  }

  const navigatorLang =
    typeof navigator !== "undefined"
      ? (navigator.language?.toLowerCase() ??
        navigator.languages?.[0]?.toLowerCase())
      : undefined;

  if (navigatorLang === "zh") {
    return "zh";
  }

  if (
    navigatorLang?.startsWith("zh-tw") ||
    navigatorLang?.startsWith("zh-hk") ||
    navigatorLang?.startsWith("zh-mo") ||
    navigatorLang?.startsWith("zh-hant")
  ) {
    return "zh-TW";
  }

  if (navigatorLang?.startsWith("zh")) {
    return "zh";
  }

  if (navigatorLang?.startsWith("ja")) {
    return "ja";
  }

  if (navigatorLang?.startsWith("tr")) {
    return "tr";
  }

  if (navigatorLang?.startsWith("ru")) {
    return "ru";
  }

  if (navigatorLang?.startsWith("en")) {
    return "en";
  }

  // Use English when the system language is recognized but the UI doesn't have
  // it (German, French, Korean, ...): most people can read English, hardly any
  // Simplified Chinese
  return navigatorLang ? "en" : DEFAULT_LANGUAGE;
};

const resources = {
  tr: { translation: tr },
  ru: { translation: ru },
  en: {
    translation: en,
  },
  ja: {
    translation: ja,
  },
  zh: {
    translation: zh,
  },
  "zh-TW": {
    translation: zhTW,
  },
};

i18n.use(initReactI18next).init({
  resources,
  lng: getInitialLanguage(), // Choose the default language from local storage or the system language
  fallbackLng: "en", // Fall back to English when a Chinese translation is missing

  interpolation: {
    escapeValue: false, // React already escapes by default
  },

  // Show debug info in development mode
  debug: false,
});

/**
 * Correct the UI language with the language saved in the backend's
 * settings.json.
 *
 * The first-screen language comes from localStorage (synchronously readable),
 * but it is only a cache: the development and release builds have different
 * WebView origins, and when WebView data is cleared it reads nothing or an old
 * value, so the UI lands on the system language. After startup, compare once
 * more with the backend settings, and switch and write back the cache if they
 * differ.
 */
export const syncLanguageFromSettings = (language?: string | null): void => {
  if (!isLanguage(language)) return;

  if (i18n.language !== language) {
    void i18n.changeLanguage(language);
  }

  try {
    if (window.localStorage.getItem("language") !== language) {
      window.localStorage.setItem("language", language);
    }
  } catch (error) {
    console.warn("[i18n] Failed to persist language preference", error);
  }
};

export default i18n;
