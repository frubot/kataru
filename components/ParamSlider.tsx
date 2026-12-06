import { useState } from 'react';
import { RotateCcw } from 'lucide-react';
import { CHAT_SAMPLING_PARAMS, type ChatSamplingKey } from '@/lib/chatSampling';
import InfoButton from './InfoButton';
import SliderValueInput from './SliderValueInput';

/** 生成パラメータ1つ分のスライダー。チェックを入れた項目だけ送信し、未チェック（null）は既定値を薄く表示する。 */
interface ParamSliderProps {
    paramKey: ChatSamplingKey;
    value: number | null;
    onChange: (v: number | null) => void;
}

export default function ParamSlider({ paramKey, value, onChange }: ParamSliderProps) {
    const param = CHAT_SAMPLING_PARAMS[paramKey];
    const isEnabled = value !== null;
    const [lastValue, setLastValue] = useState<number>(() => value ?? param.defaultValue);
    const displayValue = isEnabled ? value : lastValue;
    const isInteger = param.step >= 1;
    const formatValue = (v: number) => isInteger ? String(Math.round(v)) : v.toFixed(3);

    const handleToggle = (e: React.ChangeEvent<HTMLInputElement>) => {
        if (e.target.checked) {
            onChange(lastValue);
        } else {
            setLastValue(value ?? lastValue);
            onChange(null);
        }
    };

    const handleSliderChange = (e: React.ChangeEvent<HTMLInputElement>) => {
        const next = parseFloat(e.target.value);
        const rounded = isInteger ? Math.round(next) : parseFloat(next.toFixed(3));
        setLastValue(rounded);
        onChange(rounded);
    };

    const handleValueCommit = (next: number) => {
        setLastValue(next);
        onChange(next);
    };

    const handleReset = () => {
        setLastValue(param.defaultValue);
        onChange(param.defaultValue);
    };

    const percent = ((displayValue - param.min) / (param.max - param.min)) * 100;
    const canReset = isEnabled && value !== param.defaultValue;

    return (
        <div>
            <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginBottom: '0.375rem' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '0.375rem' }}>
                    <label
                        title={isEnabled ? 'チェックを外すとこのパラメータを送信しません' : 'チェックを入れるとこのパラメータを送信します'}
                        style={{
                            display: 'inline-flex',
                            alignItems: 'center',
                            gap: '0.5rem',
                            fontSize: '0.8125rem',
                            fontWeight: 500,
                            color: isEnabled ? 'var(--text-primary)' : 'var(--text-muted)',
                            cursor: 'pointer',
                            userSelect: 'none',
                            transition: 'color 0.15s ease',
                        }}
                    >
                        <input
                            type="checkbox"
                            checked={isEnabled}
                            onChange={handleToggle}
                            style={{
                                margin: 0,
                                width: '14px',
                                height: '14px',
                                cursor: 'pointer',
                                accentColor: 'var(--accent-primary)',
                                flexShrink: 0,
                            }}
                        />
                        {param.label}
                    </label>
                    <InfoButton text={param.hint} />
                </div>
                <div style={{ display: 'flex', alignItems: 'center', gap: '0.5rem' }}>
                    <SliderValueInput
                        value={displayValue}
                        label={formatValue(displayValue)}
                        min={param.min}
                        max={param.max}
                        decimals={isInteger ? 0 : 3}
                        color={isEnabled ? 'var(--accent-primary)' : 'var(--text-muted)'}
                        disabled={!isEnabled}
                        ariaLabel={param.label}
                        onCommit={handleValueCommit}
                    />
                    {canReset && (
                        <button
                            type="button"
                            onClick={handleReset}
                            title="デフォルト値に戻す"
                            aria-label={`${param.label}をデフォルト値に戻す`}
                            style={{
                                background: 'none',
                                border: 'none',
                                cursor: 'pointer',
                                padding: '2px',
                                color: 'var(--text-muted)',
                                display: 'flex',
                                alignItems: 'center',
                                borderRadius: '4px',
                                transition: 'color 0.15s ease',
                            }}
                            onMouseEnter={e => (e.currentTarget.style.color = 'var(--text-secondary)')}
                            onMouseLeave={e => (e.currentTarget.style.color = 'var(--text-muted)')}
                        >
                            <RotateCcw size={12} />
                        </button>
                    )}
                </div>
            </div>

            <div style={{ opacity: isEnabled ? 1 : 0.45, transition: 'opacity 0.15s ease' }}>
                {/* スライダートラック */}
                <div style={{ position: 'relative', height: '20px', display: 'flex', alignItems: 'center' }}>
                    {/* 背景トラック */}
                    <div style={{
                        position: 'absolute',
                        width: '100%',
                        height: '4px',
                        borderRadius: '2px',
                        background: 'var(--bg-tertiary)',
                        overflow: 'hidden',
                    }}>
                        {/* 塗りつぶし部分 */}
                        <div style={{
                            width: `${percent}%`,
                            height: '100%',
                            background: isEnabled
                                ? 'var(--accent-primary)'
                                : 'var(--text-muted)',
                            borderRadius: '2px',
                            transition: 'background 0.2s ease',
                        }} />
                    </div>

                    {/* Native range input (透過して重ねる) */}
                    <input
                        type="range"
                        aria-label={param.label}
                        min={param.min}
                        max={param.max}
                        step={param.step}
                        value={displayValue}
                        disabled={!isEnabled}
                        onChange={handleSliderChange}
                        style={{
                            position: 'absolute',
                            width: '100%',
                            height: '20px',
                            opacity: 0,
                            cursor: isEnabled ? 'pointer' : 'not-allowed',
                            margin: 0,
                            padding: 0,
                            zIndex: 2,
                        }}
                    />

                    {/* サム（ハンドル） */}
                    <div style={{
                        position: 'absolute',
                        left: `calc(${percent}% - 8px)`,
                        width: '16px',
                        height: '16px',
                        borderRadius: '50%',
                        background: isEnabled ? 'var(--accent-primary)' : 'var(--text-muted)',
                        boxShadow: '0 1px 4px rgba(0,0,0,0.3)',
                        transition: 'background 0.2s ease, transform 0.1s ease',
                        pointerEvents: 'none',
                        zIndex: 1,
                    }} />
                </div>

                {/* 最小・最大ラベル */}
                <div style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    marginTop: '0.25rem',
                }}>
                    <span style={{ fontSize: '0.7rem', color: 'var(--text-muted)' }}>{formatValue(param.min)}</span>
                    <span style={{ fontSize: '0.7rem', color: 'var(--text-muted)' }}>{formatValue(param.max)}</span>
                </div>
            </div>
        </div>
    );
}
