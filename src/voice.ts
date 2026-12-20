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

// Запись с микрофона -> WAV 16 кГц моно 16 бит (формат whisper.cpp). Данные остаются на ПК.
export async function startRecording() {
  const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
  const rec = new MediaRecorder(stream);
  const parts: Blob[] = [];
  rec.ondataavailable = (e) => parts.push(e.data);
  rec.start();
  return {
    stop: () =>
      new Promise<number[]>((resolve, reject) => {
        rec.onstop = async () => {
          stream.getTracks().forEach((t) => t.stop());
          try {
            const buf = await new Blob(parts).arrayBuffer();
            const ctx = new OfflineAudioContext(1, 1, 16000);
            const audio = await ctx.decodeAudioData(buf);
            const off = new OfflineAudioContext(1, Math.max(1, Math.ceil(audio.duration * 16000)), 16000);
            const src = off.createBufferSource();
            src.buffer = audio;
            src.connect(off.destination);
            src.start();
            const pcm = (await off.startRendering()).getChannelData(0);
            const out = new DataView(new ArrayBuffer(44 + pcm.length * 2));
            const w = (o: number, s: string) => [...s].forEach((c, i) => out.setUint8(o + i, c.charCodeAt(0)));
            w(0, "RIFF"); out.setUint32(4, 36 + pcm.length * 2, true); w(8, "WAVEfmt ");
            out.setUint32(16, 16, true); out.setUint16(20, 1, true); out.setUint16(22, 1, true);
            out.setUint32(24, 16000, true); out.setUint32(28, 32000, true); out.setUint16(32, 2, true); out.setUint16(34, 16, true);
            w(36, "data"); out.setUint32(40, pcm.length * 2, true);
            pcm.forEach((v, i) => out.setInt16(44 + i * 2, Math.max(-1, Math.min(1, v)) * 32767, true));
            resolve(Array.from(new Uint8Array(out.buffer)));
          } catch (e) {
            reject(e);
          }
        };
        rec.stop();
      }),
  };
}
