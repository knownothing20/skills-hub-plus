import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import { resources } from './resources'

const languageStorageKey = 'skills-language'

const getStoredLanguage = () => {
  if (typeof window === 'undefined') return null
  try {
    const stored = window.localStorage.getItem(languageStorageKey)
    if (stored === 'en' || stored === 'zh') return stored
  } catch {
    // ignore storage failures
  }
  return null
}

/**
 * 没有保存过语言时跟随系统，而不是一律给英文。
 * 之前写死 `?? 'en'`，导致全新配置（首次安装、临时配置目录）在中文系统上
 * 一进来就是英文界面，用户看到的是「英文壳子里夹中文」的半成品。
 */
const detectLanguage = (): 'en' | 'zh' => {
  const stored = getStoredLanguage()
  if (stored) return stored
  if (typeof navigator === 'undefined') return 'en'
  const nav = (navigator.language || '').toLowerCase()
  return nav.startsWith('zh') ? 'zh' : 'en'
}

void i18n.use(initReactI18next).init({
  resources,
  lng: detectLanguage(),
  fallbackLng: 'en',
  interpolation: {
    escapeValue: false,
  },
})

export default i18n
