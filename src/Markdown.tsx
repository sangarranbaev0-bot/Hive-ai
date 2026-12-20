import { ReactNode, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// shortcut: one keyword list for all languages. Links open only through the backend, which allows http(s) only.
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
  return t.split(/(\[[^\]\n]+\]\(https?:\/\/[^\s)]+\)|`[^`\n]+`|\*\*[^*\n]+\*\*|\*[^*\n]+\*)/g).map((p, i) => {
    const a = /^\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)$/.exec(p);
    if (a) return <a key={i} href={a[2]} title={a[2]} onClick={(e) => { e.preventDefault(); void invoke("open_link", { url: a[2] }); }}>{a[1]}</a>;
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
  const lines = text.split("\n");
  const cells = (l: string) => l.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
  for (let n = 0; n < lines.length; n++) {
    const line = lines[n];
    // table: a header row, a |---|---| row, then rows while they start with |
    if (line.trim().startsWith("|") && /^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$/.test(lines[n + 1] ?? "")) {
      flush();
      const head = cells(line);
      const rows: string[][] = [];
      for (n += 2; n < lines.length && lines[n].trim().startsWith("|"); n++) rows.push(cells(lines[n]));
      n--;
      out.push(
        <div key={`${key}t${out.length}`} className="tbl"><table>
          <thead><tr>{head.map((c, i) => <th key={i}>{inline(c)}</th>)}</tr></thead>
          <tbody>{rows.map((r, i) => <tr key={i}>{head.map((_, j) => <td key={j}>{inline(r[j] ?? "")}</td>)}</tr>)}</tbody>
        </table></div>,
      );
      continue;
    }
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
