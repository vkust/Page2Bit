/* Flow DOCX preview fixes for docx-preview (DOM post-processing). */

const W_NS = 'http://schemas.openxmlformats.org/wordprocessingml/2006/main';
const TWIPS_TO_PX = 1 / 15; // 1 twip = 1/20pt, 1px = 0.75pt
const DEFAULT_TAB_STOP_PX = 48; // Word default 0.5in tab stop

function compactText(text) {
  return String(text || '').replace(/[\s\u00a0\u2003]+/g, '');
}

export function parseFlowDocxParagraphs(xmlText) {
  if (!xmlText) return [];
  const xml = new DOMParser().parseFromString(xmlText, 'application/xml');
  const body = xml.getElementsByTagNameNS(W_NS, 'body')[0];
  if (!body) return [];
  const paragraphs = [];
  for (const child of [...body.children]) {
    if (child.localName !== 'p') continue;
    const tabs = [];
    let tabsLeft = true;
    for (const tabsEl of child.getElementsByTagNameNS(W_NS, 'tabs')) {
      for (const tab of [...tabsEl.children]) {
        if (tab.localName !== 'tab') continue;
        const val = tab.getAttributeNS(W_NS, 'val') || 'left';
        if (val !== 'left' && val !== 'bar') {
          tabsLeft = false;
        } else {
          tabs.push((Number(tab.getAttributeNS(W_NS, 'pos')) || 0) * TWIPS_TO_PX);
        }
      }
    }
    const runs = [];
    let tabCount = 0;
    for (const run of child.getElementsByTagNameNS(W_NS, 'r')) {
      let text = '';
      let spacing = 0;
      for (const node of [...run.children]) {
        if (node.localName === 't') {
          text += node.textContent || '';
        } else if (node.localName === 'tab') {
          tabCount += 1;
        } else if (node.localName === 'rPr') {
          for (const sp of node.getElementsByTagNameNS(W_NS, 'spacing')) {
            const val = sp.getAttributeNS(W_NS, 'val');
            if (val != null) spacing = Number(val) || 0;
          }
        }
      }
      if (text) runs.push({ text, spacing });
    }
    let paraText = '';
    for (const t of child.getElementsByTagNameNS(W_NS, 't')) {
      paraText += t.textContent || '';
    }
    paragraphs.push({
      text: compactText(paraText),
      tabs: tabsLeft ? tabs.sort((a, b) => a - b) : null,
      tabCount,
      runs,
    });
  }
  return paragraphs;
}

function fixFlowParagraph(paragraph, desc) {
  // docx-preview drops w:spacing character tracking from runs. Apply it back
  // so condensed headings do not wrap in the browser (Word fits them).
  const spans = [...paragraph.querySelectorAll('span[style*="font-family"]')];
  if (desc.runs.length && spans.length === desc.runs.length) {
    desc.runs.forEach((run, index) => {
      if (run.spacing) {
        spans[index].style.letterSpacing = `${run.spacing / 20}pt`;
      }
    });
  }
  if (!desc.tabCount || desc.tabs === null) return;
  const tabStops = [...paragraph.querySelectorAll('.docx-tab-stop')];
  if (tabStops.length !== desc.tabCount) return;
  const tabWrappers = [...paragraph.children].filter(
    (child) =>
      child.querySelector?.('.docx-tab-stop') &&
      !compactText(child.textContent) &&
      child.querySelectorAll('.docx-tab-stop').length === 1,
  );
  if (tabWrappers.length !== desc.tabCount) return;
  // Flow lines with tab stops are single visual lines positioned from the PDF;
  // docx-preview renders every tab as an em space instead of a tab stop.
  paragraph.style.whiteSpace = 'nowrap';
  const style = getComputedStyle(paragraph);
  const parent = paragraph.parentElement || paragraph;
  const parentStyle = getComputedStyle(parent);
  const parentLeft =
    parent.getBoundingClientRect().left +
    (parseFloat(parentStyle.paddingLeft) || 0) +
    (parseFloat(parentStyle.borderLeftWidth) || 0);
  const contentLeft =
    paragraph.getBoundingClientRect().left +
    (parseFloat(style.paddingLeft) || 0) +
    (parseFloat(style.borderLeftWidth) || 0);
  const indent = parseFloat(style.textIndent) || 0;
  let cursor = Math.max(0, contentLeft + indent - parentLeft);
  for (const node of [...paragraph.children]) {
    if (
      node.nodeType === 1 &&
      node.querySelector?.('.docx-tab-stop') &&
      !compactText(node.textContent)
    ) {
      let stop = desc.tabs.find((value) => value > cursor + 0.5);
      if (stop == null) {
        stop = (Math.floor(cursor / DEFAULT_TAB_STOP_PX) + 1) * DEFAULT_TAB_STOP_PX;
      }
      const spacer = document.createElement('span');
      spacer.style.cssText = `display:inline-block;width:${Math.max(0, stop - cursor)}px;`;
      node.replaceWith(spacer);
      cursor = stop;
      continue;
    }
    if (node.nodeType === 3) {
      const range = document.createRange();
      range.selectNodeContents(node);
      const rect = range.getBoundingClientRect();
      if (rect.width > 0 || node.textContent.trim()) {
        cursor = rect.right - parentLeft;
      }
    } else if (node.nodeType === 1) {
      const rect = node.getBoundingClientRect();
      if (rect.width > 0 || (node.textContent || '').trim()) {
        cursor = rect.right - parentLeft;
      }
    }
  }
}

export function applyFlowDocxParagraphFixes(bodyHost, xmlText) {
  const descriptors = parseFlowDocxParagraphs(xmlText);
  if (!descriptors.length) return;
  const domParas = [...bodyHost.querySelectorAll('section.docx > article > p')];
  if (!domParas.length) return;
  let cursor = 0;
  for (const paragraph of domParas) {
    const wanted = compactText(paragraph.textContent);
    let match = -1;
    if (cursor < descriptors.length && descriptors[cursor].text === wanted) {
      match = cursor;
    } else {
      const limit = Math.min(descriptors.length, cursor + 16);
      for (let index = cursor + 1; index < limit; index += 1) {
        if (descriptors[index].text !== wanted) continue;
        match = index;
        break;
      }
    }
    if (match < 0) continue;
    fixFlowParagraph(paragraph, descriptors[match]);
    cursor = match + 1;
  }
}

function stretchJustifiedBreaks(root) {
  // Browsers do not justify the line before a forced <br/>, but Word does
  // when the break is inside a justified paragraph. Split such paragraphs
  // into per-source-line blocks and stretch every segment but the last.
  for (const p of [...root.querySelectorAll('p')]) {
    if (!p.querySelector('br')) continue;
    if (getComputedStyle(p).textAlign !== 'justify') continue;
    const segments = [[]];
    for (const node of [...p.childNodes]) {
      const br = node.nodeName === 'BR' ? node : node.querySelector?.('br');
      if (br) {
        segments.push([]);
        continue;
      }
      segments[segments.length - 1].push(node);
    }
    if (segments.length < 2) continue;
    const lineHeight = getComputedStyle(p).lineHeight;
    const fragment = document.createDocumentFragment();
    segments.forEach((nodes, index) => {
      const div = document.createElement('div');
      div.style.textAlign = 'justify';
      if (index < segments.length - 1) div.style.textAlignLast = 'justify';
      if (lineHeight) div.style.lineHeight = lineHeight;
      if (!nodes.length) div.style.minHeight = '1em';
      for (const node of nodes) div.appendChild(node);
      fragment.appendChild(div);
    });
    p.replaceChildren(fragment);
  }
}

export function fixFlowPreview(bodyHost, styleHost, xmlText = null) {
  // docx-preview renders anchored full-page shapes (the transparent vector
  // decoration layer of forms: underlines, boxes) as in-flow images, pushing
  // all text down by one page. Move page-sized images to absolute page
  // backgrounds behind the article content.
  for (const section of bodyHost.querySelectorAll('section.docx')) {
    const pageW = parseFloat(section.style.width);
    const pageH = parseFloat(section.style.minHeight || section.style.height);
    if (!(pageW > 0 && pageH > 0)) continue;
    let moved = false;
    for (const img of [...section.querySelectorAll('img')]) {
      const w = parseFloat(img.style.width);
      const h = parseFloat(img.style.height);
      if (!(w > 0 && h > 0)) continue;
      if (Math.abs(w - pageW) > 2.5 || Math.abs(h - pageH) > 2.5) continue;
      const holder = img.parentElement;
      section.insertBefore(img, section.firstChild);
      if (holder && holder !== section && !holder.textContent.trim() && !holder.children.length) {
        holder.remove();
      }
      img.style.position = 'absolute';
      img.style.left = '0';
      img.style.top = '0';
      img.style.width = `${pageW}pt`;
      img.style.height = `${pageH}pt`;
      img.style.zIndex = '0';
      img.style.pointerEvents = 'none';
      moved = true;
    }
    if (moved) {
      section.style.position = 'relative';
      const article = section.querySelector(':scope > article');
      if (article) {
        article.style.position = 'relative';
        article.style.zIndex = '1';
      }
    }
  }
  // docx-preview merges the linked Heading Char style (blue, theme font) into
  // heading spans; our generated headings are explicit runs, so a plain
  // (non-!important) override restores the styles.xml heading look while
  // inline run colors/fonts still win.
  const style = document.createElement('style');
  style.textContent = [
    'p.docx_heading1 span,p.docx_heading2 span,p.docx_heading3 span,p.docx_heading4 span{color:#000;font-family:Arial,sans-serif;}',
  ].join('\n');
  styleHost.appendChild(style);
  applyFlowDocxParagraphFixes(bodyHost, xmlText);
  stretchJustifiedBreaks(bodyHost);
}
