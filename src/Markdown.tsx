import { ReactNode, useState } from "react";

// shortcut: one keyword list for all languages and no tables or links (links would need a safe-URL policy).
const KW = "def|class|return|if|else|elif|for|while|in|import|from|as|fn|let|mut|const|var|function|async|await|pub|use|struct|impl|enum|match|new|try|catch|except|throw|true|false|null|None|True|False|self|this|int|str|bool|void|SELECT|FROM|WHERE|INSERT|UPDATE|DELETE|CREATE|TABLE";
const TOKEN = new RegExp(
  String.raw`(\/\/[^\n]*|#[^\n]*|\/\*[\s\S]*?\*\/)|("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')|(\b\d+(?:\.\d+)?\b)|(\b(?:${KW})\b)`,
  "g",
);

export function highlight(code: string): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  for (const m of code.matchAll(TOKEN)) {
    const i = m.index ?? 0;
    if (i > last) out.push(code.slice(last, i));
    const cls = m[1] ? "c" : m[2] ? "s" : m[3] ? "n" : "k";
    out.push(<span key={i} className={"tok-" + cls}>{m[0]}</span>);
    last = i + m[0].length;
  }
  if (last < code.length) out.push(code.slice(last));
  return out;
}

function Code({ lang, text }: { lang: string; text: string }) {
  const [done, setDone] = useState(false);
  return (
    <div className="code">
      <div className="codebar">
        <span>{lang || "код"}</span>
        <button
          onClick={() => {
            void navigator.clipboard?.writeText(text).then(() => {
              setDone(true);
              setTimeout(() => setDone(false), 1500);
            });
          }}
        >
          {done ? "Скопировано" : "Копировать"}
        </button>
      </div>
      <pre><code>{highlight(text)}</code></pre>
    </div>
  );
}

function inline(t: string): ReactNode[] {
  return t.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*|\*[^*\n]+\*)/g).map((p, i) => {
    if (p.startsWith("`") && p.length > 2) return <code key={i}>{p.slice(1, -1)}</code>;
    if (p.startsWith("**") && p.length > 4) return <b key={i}>{p.slice(2, -2)}</b>;
    if (p.startsWith("*") && p.length > 2) return <i key={i}>{p.slice(1, -1)}</i>;
    return p;
  });
}

function prose(text: string, key: string): ReactNode[] {
  const out: ReactNode[] = [];
  let para: string[] = [];
  let list: { ordered: boolean; items: string[] } | null = null;
  const flush = () => {
    if (para.length) out.push(<p key={`${key}p${out.length}`}>{inline(para.join(" "))}</p>);
    para = [];
    if (list) {
      const Tag = list.ordered ? "ol" : "ul";
      out.push(<Tag key={`${key}l${out.length}`}>{list.items.map((x, i) => <li key={i}>{inline(x)}</li>)}</Tag>);
      list = null;
    }
  };
  for (const line of text.split("\n")) {
    const h = /^(#{1,3})\s+(.*)/.exec(line);
    const li = /^\s*([-*]|\d+\.)\s+(.*)/.exec(line);
    if (!line.trim()) flush();
    else if (h) {
      flush();
      out.push(<div key={`${key}h${out.length}`} className={"h" + h[1].length}>{inline(h[2])}</div>);
    } else if (li) {
      const ordered = /\d/.test(li[1]);
      if (para.length || (list && list.ordered !== ordered)) flush();
      list ??= { ordered, items: [] };
      list.items.push(li[2]);
    } else {
      if (list) flush();
      para.push(line.trim());
    }
  }
  flush();
  return out;
}

/** Markdown subset: headings, lists, bold/italic, inline code and fenced code blocks with highlighting. No HTML is ever inserted. */
export default function Markdown({ text }: { text: string }) {
  const out: ReactNode[] = [];
  let last = 0;
  // An unclosed fence (a streaming answer) is shown as code already.
  for (const m of text.matchAll(/```([^\n]*)\n([\s\S]*?)(?:```|$)/g)) {
    const i = m.index ?? 0;
    out.push(...prose(text.slice(last, i), `a${i}`));
    out.push(<Code key={`c${i}`} lang={m[1].trim()} text={m[2].replace(/\n$/, "")} />);
    last = i + m[0].length;
  }
  out.push(...prose(text.slice(last), "z"));
  return <>{out}</>;
}
