// Озвучивание ответов системными голосами Windows (speechSynthesis): работает на этом ПК, звук наружу не уходит.
const get = (k: string, d: string) => { try { return localStorage.getItem(k) ?? d; } catch { return d; } };
export const voiceCfg = {
  name: () => get("voice_name", ""),
  rate: () => Number(get("voice_rate", "1")) || 1,
  set: (k: "voice_name" | "voice_rate", v: string) => { try { localStorage.setItem(k, v); } catch { /* без хранилища настройки не сохранятся */ } },
};
export const canSpeak = () => typeof speechSynthesis !== "undefined";
export const voices = () => (canSpeak() ? speechSynthesis.getVoices() : []);
export const stopSpeaking = () => canSpeak() && speechSynthesis.cancel();

// Язык по алфавиту: кириллица -> ru, иначе en. Для других языков выберите голос вручную.
export const detectLang = (t: string) => ((t.match(/[а-яё]/gi)?.length ?? 0) > (t.match(/[a-z]/gi)?.length ?? 0) ? "ru" : "en");

const plain = (t: string) => t.replace(/```[\s\S]*?```/g, " фрагмент кода ").replace(/[#*_`>|]/g, "").replace(/\[(\d+)\]/g, "");

export function speak(text: string, onEnd?: () => void) {
  if (!canSpeak()) return false;
  stopSpeaking();
  const u = new SpeechSynthesisUtterance(plain(text).slice(0, 6000));
  const lang = detectLang(text);
  const all = voices();
  const chosen = all.find((v) => v.name === voiceCfg.name());
  u.voice = chosen ?? all.find((v) => v.lang.toLowerCase().startsWith(lang)) ?? null;
  u.lang = u.voice?.lang ?? lang;
  u.rate = voiceCfg.rate();
  u.onend = u.onerror = () => onEnd?.();
  speechSynthesis.speak(u);
  return true;
}
