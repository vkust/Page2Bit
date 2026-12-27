"""Unit and opt-in real-file tests for benchmarks/quality_cases.py."""

# ruff: noqa: RUF001  (Cyrillic OCR fixtures contain intentional confusable letters)

from __future__ import annotations

import importlib.util
import os
from pathlib import Path

import pytest

from pdftoall.model import Block, Document, Page, Table, TableCell

ROOT = Path(__file__).resolve().parents[1]


def _load_quality_cases():
    path = ROOT / "benchmarks" / "quality_cases.py"
    spec = importlib.util.spec_from_file_location("quality_cases_bench", path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _table(rows: list[list[str]]) -> Table:
    width = max(len(row) for row in rows)
    col_edges = [float(i * 100) for i in range(width + 1)]
    cells = [
        [TableCell(text=cell) if cell else None for cell in row] + [None] * (width - len(row))
        for row in rows
    ]
    return Table(rows=rows, col_edges=col_edges, cells=cells)


def _plan_doc() -> Document:
    page1 = Page(
        number=1,
        width=595,
        height=842,
        blocks=[
            Block(
                kind="paragraph",
                text=(
                    "СОГЛАСОВАНО Председатель профкома МАОУ СОШ № 1 Нужин Ю.А. "
                    "УТВЕРЖДЕНО Директор МАОУ СОШ № 1 Четвертак О.В. "
                    "Приказ № 306-А от «14» декабря 2026"
                ),
                bbox=[0, 0, 10, 10],
            )
        ],
    )
    page2 = Page(
        number=2,
        width=595,
        height=842,
        blocks=[Block(kind="paragraph", text="предупреждение коррупционных правонарушений; коррупции»; № 273-ФЗ", bbox=[0, 0, 10, 10])],
    )
    page3 = Page(
        number=3,
        width=595,
        height=842,
        blocks=[Block(kind="paragraph", text="оптимизация и конкретизация", bbox=[0, 0, 10, 10])],
    )
    page4 = Page(
        number=4,
        width=595,
        height=842,
        blocks=[Block(kind="table", bbox=[0, 0, 10, 10], table=_table([
            ["No", "Мероприятия", "Сроки", "Ответственные"],
            ["1.", "Разработка", "декабрь 2026 г.", "Директор"],
            ["2.", "Организация", "по графику", "Директор"],
            ["3.", "Анализ", "август", "Директор"],
            ["4.", "Использование", "в течение года", "Директор"],
            ["5.", "Организация", "в течение года", "Директор"],
            ["6.", "Усиление", "апрель", "Директор"],
        ]))],
    )
    page5 = Page(
        number=5,
        width=595,
        height=842,
        blocks=[Block(kind="table", bbox=[0, 0, 10, 10], table=_table([
            ["7.", "Усиление", "в течение года", "Директор"],
            ["8.", "Рассмотрение", "октябрь", "Директор"],
            ["9.", "Размещение", "январь", "Директор"],
            ["10.", "Привлечение", "по факту", "Директор"],
            ["11.", "Обеспечение", "постоянно", "Директор"],
            ["12.", "Проведение", "октябрь", "Директор"],
        ]))],
    )
    page6 = Page(
        number=6,
        width=595,
        height=842,
        blocks=[Block(kind="table", bbox=[0, 0, 10, 10], table=_table([
            ["13.", "Изучение", "сентябрь", "Директор"],
            ["14.", "Информирование", "при трудоустройстве", "Специалист"],
            ["15.", "Организация", "При установлении", "Директор"],
            ["16.", "Обеспечение", "Постоянно", "Директор"],
            ["17.", "Экспертиза", "По мере поступления", "Директор"],
            ["18.", "Контроль", "декабрь", "Директор"],
        ]))],
    )
    return Document(pages=[page1, page2, page3, page4, page5, page6])


def _base_doc(page_count: int) -> Document:
    return Document(pages=[Page(number=i, width=595, height=842) for i in range(1, page_count + 1)])


def test_plan_checks_detect_columns_and_garbled_lines():
    module = _load_quality_cases()
    assert module.check_plan(_plan_doc()) == []

    broken = _plan_doc()
    broken.pages[1].blocks[0].text = "коррупции»; «ии^ddo"
    assert any("garbled OCR" in e for e in module.check_plan(broken))

    collapsed = _plan_doc()
    collapsed.pages[4].blocks[0].table = _table([
        ["7. Усиление в течение года Директор", "", "", ""],
        ["8. Рассмотрение октябрь Директор", "", "", ""],
    ])
    errors = module.check_plan(collapsed)
    assert any("collapsed" in e for e in errors)


def test_aerodynamics_checks_formula_images_and_background_blobs(tmp_path):
    module = _load_quality_cases()
    doc = _base_doc(10)
    doc.pages[1] = Page(
        number=2,
        width=595,
        height=842,
        blocks=[
            Block(kind="image", bbox=[240, 57, 369, 94], image=_tiny_png()),
            Block(kind="image", bbox=[247, 174, 369, 212], image=_tiny_png()),
            Block(kind="paragraph", text="следовательно, Величина потребной скорости", bbox=[0, 0, 10, 10]),
        ],
    )
    assert module.check_aerodynamics(doc) == []
    # A large opaque page background is the old black-blob regression.
    from PIL import Image

    buffer = __import__("io").BytesIO()
    Image.new("RGBA", (200, 200), (0, 0, 0, 255)).save(buffer, format="PNG")
    doc.pages[1].background = type("Bg", (), {"data": buffer.getvalue()})()
    errors = module.check_aerodynamics(doc)
    assert any("opaque pixels" in e for e in errors)


def _tiny_png():
    from PIL import Image

    buffer = __import__("io").BytesIO()
    Image.new("RGB", (4, 4), "white").save(buffer, format="PNG")
    return type("Img", (), {"data": buffer.getvalue(), "width": 4, "height": 4})()


def test_mir_check_structure():
    module = _load_quality_cases()
    doc = _base_doc(370)
    for page in doc.pages[:110]:
        page.blocks.append(Block(kind="table", bbox=[0, 0, 10, 10], table=_table([["a"]])))
    # Force char_count over threshold with text on pages.
    for page in doc.pages[:200]:
        page.blocks.append(Block(kind="paragraph", text="x" * 4000, bbox=[0, 0, 10, 10]))
    assert module.check_mir(doc) == []
    assert any("expected 370" in e for e in module.check_mir(_base_doc(1)))


REAL_FILES = {
    "aerodynamics": Path.home() / "Downloads" / "aerodynamics04.pdf",
    "plan": Path.home() / "Downloads" / "plan.pdf",
    "mir": Path.home() / "Downloads" / "Mir_Arktici_V-2.pdf",
}


@pytest.mark.skipif(
    os.environ.get("PDFTOALL_QUALITY_REAL") != "1",
    reason="set PDFTOALL_QUALITY_REAL=1 with UniDoc binary/models to run real-file quality cases",
)
@pytest.mark.parametrize("name", sorted(REAL_FILES))
def test_real_quality_case(name):
    path = REAL_FILES[name]
    if not path.is_file():
        pytest.skip(f"real file not found: {path}")
    module = _load_quality_cases()
    errors = module.run_checks({name: path})[name]
    assert errors == [], errors
