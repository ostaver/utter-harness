---
name: "mistral-text-to-speech"
description: "Use Mistral Studio text-to-speech to prepare user-provided speech text, including pace, emotion, disfluency, and pause tags, in an Aside agent browser."
---

# Mistral text to speech

1. Open an Aside agent browser using `aside exec` and navigate to https://console.mistral.ai/audio/text-to-speech. Check `aside exec --help` for the installed CLI's current invocation; do not invent CLI flags. Prefer an existing Mistral tab and authenticated session where available. If Aside is not installed or available, open that URL in the user's default browser instead, using the available browser or desktop automation. If the user is not logged in, bring them to the sign-in page, ask them to log in, and wait for them to finish. Do not request credentials in chat. Verify sign-in before continuing; if the environment cannot wait for or observe sign-in, explain the limitation and resume when the user confirms.
2. Inspect the current page and locate the textbox labeled "Text to generate speech from". Insert the text the user wants spoken, preserving their wording, paragraph breaks, and any tags they supplied. Respect the page's current character limit (observed: 4,000 characters); if text exceeds it, prepare manageable chunks without dropping content, and explain the split.
3. Add supported tags only where needed to achieve the requested delivery. Place tags after each paragraph when appropriate, as requested by the user; a tag is not required after every paragraph. Preserve explicit placement and tags from the user. Do not invent tags or change the intended words. Disfluencies and pauses belong where the sound or silence is wanted; use sparingly. If the effect of tag placement is uncertain, don't claim a particular scope or result without checking the current product documentation.
4. Verify the textbox contents and selected settings. Leave existing model, voice, language, and expressiveness unchanged unless the user requests otherwise. When the user asks for speech or audio, click Generate, wait for the result, and verify that generation succeeded. For multi-part text, generate each chunk in order. Check any displayed cost or usage implications before generating and follow applicable confirmation requirements. If the user asks only to prepare or insert text, stop without generating. Download or save the audio if the user asks, and report the result and any remaining action.

## Supported speech tags

Use exact spelling, lowercase and brackets:

- Pace: `[pace=very-slow]`, `[pace=slow]`, `[pace=moderate]`, `[pace=fast]`, `[pace=very-fast]`.
- Emotion: `[emotion=amused]`, `[emotion=angry]`, `[emotion=anxious]`, `[emotion=apologetic]`, `[emotion=assertive]`, `[emotion=bored]`, `[emotion=calm]`, `[emotion=confident]`, `[emotion=confused]`, `[emotion=curious]`, `[emotion=determined]`, `[emotion=disappointed]`, `[emotion=disgusted]`, `[emotion=excited]`, `[emotion=frustrated]`, `[emotion=happy]`, `[emotion=playful]`, `[emotion=proud]`, `[emotion=reflective]`, `[emotion=resigned]`, `[emotion=sad]`, `[emotion=sarcastic]`, `[emotion=skeptical]`, `[emotion=somber]`, `[emotion=surprised]`, `[emotion=tense]`, `[emotion=tired]`, `[emotion=urgent]`, `[emotion=wistful]`.
- Disfluencies: `[um]`, `[uh]`, `[laugh]`, `[breath]`, `[sigh]`, `[gasp]`, `[sniff]`, `[cough]`, `[throat clearing]`, `[yawn]`, `[chuckle]`, `[laugh hard]`, `[gasping]`.
- Pauses: `[pause]`, `[pause=long]`.
