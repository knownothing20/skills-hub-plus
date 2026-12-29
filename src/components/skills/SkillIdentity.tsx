import { Copy } from 'lucide-react'
import type { ReactNode } from 'react'
import type { TFunction } from 'i18next'
import { toast } from 'sonner'
import SkillIcon from './SkillIcon'
import type { ManagedSkill } from './types'

type Props = {
  skill: Pick<ManagedSkill, 'name' | 'description' | 'version' | 'icon_data_url' | 'brand_color'>
  t: TFunction
  sourceLabel: string
  copyValue: string
  onOpenDetail: () => void
  children?: ReactNode
}

export default function SkillIdentity({ skill, t, sourceLabel, copyValue, onOpenDetail, children }: Props) {
  const description = skill.description?.trim()
  const handleCopySource = async () => {
    if (!copyValue) return
    try {
      await navigator.clipboard.writeText(copyValue)
      toast.success(t('copied'))
    } catch {
      toast.error(t('copyFailed'))
    }
  }

  return (
    <div className="skill-identity">
      <SkillIcon
        name={skill.name}
        iconDataUrl={skill.icon_data_url}
        brandColor={skill.brand_color}
      />
      <div className="skill-identity-copy">
        <div className="skill-title-line">
          <button className="skill-name clickable" type="button" title={skill.name} onClick={onOpenDetail}>
            {skill.name}
          </button>
          {/* 版本号徽章：没有声明版本号的技能也显示 v0，不留空位——
              只有 8/48 声明了版本，若按「没有就不渲染」处理，其余 40 个
              技能的行会参差不齐。固定 min-width 保证各行右边界一致。 */}
          <span
            className={`skill-version-badge${skill.version ? '' : ' is-unversioned'}`}
            title={
              skill.version
                ? t('card.versionDeclaredTitle', { version: skill.version })
                : t('card.versionMissingTitle')
            }
            aria-label={
              skill.version
                ? t('card.versionDeclaredAria', { version: skill.version })
                : t('card.versionMissingAria')
            }
          >
            v{skill.version ?? '0'}
          </span>
          {children}
          <button
            className="skill-source-copy"
            type="button"
            title={`${t('copy')}：${sourceLabel}`}
            aria-label={`${t('copy')}：${sourceLabel}`}
            onClick={() => void handleCopySource()}
            disabled={!copyValue}
          >
            <Copy size={12} />
          </button>
        </div>
        {description ? (
          <div className="skill-description" title={description}>
            {description}
          </div>
        ) : null}
      </div>
    </div>
  )
}
