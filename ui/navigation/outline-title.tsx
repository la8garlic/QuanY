/**
 * One outline row's title, with its inline Markdown rendered.
 *
 * React nodes are built from the parsed tree instead of `dangerouslySetInnerHTML`, so nothing a
 * heading contains can ever become markup — the title is data, not HTML.
 */
import type { ReactNode } from "react";
import { parseOutlineInline, type OutlineInlineNode } from "./outline-markdown";

function renderNodes(nodes: readonly OutlineInlineNode[], path: string): ReactNode[] {
  return nodes.map((node, index) => {
    const key = path + "." + index;
    switch (node.kind) {
      case "text": return node.text;
      case "code": return <code key={key}>{node.text}</code>;
      case "strong": return <strong key={key}>{renderNodes(node.children, key)}</strong>;
      case "em": return <em key={key}>{renderNodes(node.children, key)}</em>;
      case "del": return <del key={key}>{renderNodes(node.children, key)}</del>;
    }
  });
}

export function OutlineTitle({ text }: { text: string }) {
  return <>{renderNodes(parseOutlineInline(text), "")}</>;
}
