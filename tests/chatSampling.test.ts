import { describe, expect, test } from 'vitest';

import { CHAT_SAMPLING_PARAMS, normalizeChatSampling } from '../lib/chatSampling';

describe('normalizeChatSampling', () => {
    test('omits unset or non-numeric parameters so only checked parameters are sent', () => {
        expect(normalizeChatSampling({})).toEqual({});
        expect(normalizeChatSampling(null)).toEqual({});
        expect(normalizeChatSampling({
            temperature: undefined,
            topP: null,
            topK: '40',
            minP: Number.NaN,
            frequencyPenalty: Number.POSITIVE_INFINITY,
        })).toEqual({});
    });

    test('preserves explicit default values and clamps out-of-range values', () => {
        expect(normalizeChatSampling({
            temperature: CHAT_SAMPLING_PARAMS.temperature.defaultValue,
            topP: CHAT_SAMPLING_PARAMS.topP.defaultValue,
            topK: 40.6,
            minP: -0.5,
            frequencyPenalty: 5,
            presencePenalty: -5,
            repetitionPenalty: 1.15,
        })).toEqual({
            temperature: 0.8,
            topP: 1,
            topK: 41,
            minP: 0,
            frequencyPenalty: 2,
            presencePenalty: -2,
            repetitionPenalty: 1.15,
        });
    });
});
