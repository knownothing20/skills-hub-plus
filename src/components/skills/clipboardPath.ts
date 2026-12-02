import type { TFunction } from 'i18next'
import { toast } from 'sonner'

/**
 * 把路径写进剪贴板，并给出成功/失败提示。
 *
 * 为什么用 `navigator.clipboard` 而不是 Tauri 的 clipboard 插件：
 * WebView2 里这个 API 可用，仓库里复制技能来源（`SkillCard.handleCopySource`）
 * 已经是这么做的，再加一个插件只会多一份 ACL 需要维护——而 ACL 正是
 * 「在资源管理器中打开」坏掉的原因，同类坑不值得踩第二次。
 *
 * 失败时退回隐藏 textarea + `execCommand('copy')`：WebView2 在某些下会拒绝
 * clipboard 写入。用户点菜单这一刻本身就是「用户手势」，兜底路径能接住，
 * 总比只弹一个「复制失败」让人干瞪眼强。
 */
export async function copyPathToClipboard(path: string, t: TFunction): Promise<void> {
  if (!path.trim()) {
    toast.error(t('menu.copyPathFailed'))
    return
  }

  try {
    await navigator.clipboard.writeText(path)
    toast.success(t('menu.pathCopied'))
  } catch {
    const textarea = document.createElement('textarea')
    textarea.value = path
    textarea.setAttribute('readonly', '')
    textarea.style.position = 'fixed'
    textarea.style.top = '-9999px'
    textarea.style.opacity = '0'
    document.body.appendChild(textarea)
    textarea.select()
    try {
      if (document.execCommand('copy')) {
        toast.success(t('menu.pathCopied'))
      } else {
        toast.error(t('menu.copyPathFailed'))
      }
    } catch {
      toast.error(t('menu.copyPathFailed'))
    } finally {
      document.body.removeChild(textarea)
    }
  }
}