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
        blocks=[
            Block(
                kind="paragraph",
                text="предупреждение коррупционных правонарушений; коррупции»; № 273-ФЗ",
                bbox=[0, 0, 10, 10],
            ),
            Block(kind="heading", text="2. Цели и задачи", bbox=[0, 0, 10, 10]),
            *[
                Block(kind="bullet", text="item", marker="•", bbox=[0, 0, 10, 10])
                for _ in range(10)
            ],
        ],
    )
    page3 = Page(
        number=3,
        width=595,
        height=842,
        blocks=[
            Block(
                kind="paragraph",
                text="оптимизация и конкретизация",
                bbox=[0, 0, 10, 10],
            ),
            Block(
                kind="heading",
                text="3. Ожидаемые результаты реализации Плана",
                bbox=[0, 0, 10, 10],
            ),
            *[
                Block(kind="bullet", text="item", marker="•", bbox=[0, 0, 10, 10])
                for _ in range(12)
            ],
        ],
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
    page1.blocks[0].text += (
        " осуществляет директор школы повышение эффективности управления "
        "работников, направленных должностными лицами школы"
    )
    page1.background = _tiny_png()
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

    no_bg = _plan_doc()
    no_bg.pages[0].background = None
    assert any("decoration background" in e for e in module.check_plan(no_bg))

    stray_bg = _plan_doc()
    stray_bg.pages[1].background = _tiny_png()
    assert any("page 2: unexpected decoration background" in e for e in module.check_plan(stray_bg))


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
            Block(
                kind="paragraph",
                text="следовательно, Величина потребной скорости",
                bbox=[0, 0, 10, 10],
            ),
        ],
    )
    doc.pages[3] = Page(
        number=4,
        width=595,
        height=842,
        blocks=[
            Block(
                kind="paragraph",
                text="Решение. 1. Определим скорость полета",
                bbox=[0, 0, 10, 10],
            )
        ],
    )
    doc.pages[5] = Page(
        number=6,
        width=595,
        height=842,
        blocks=[
            Block(
                kind="paragraph",
                text="Интервал вторых режимов - это все скорости",
                bbox=[0, 0, 10, 10],
            ),
            Block(kind="image", bbox=[71.8, 729.2, 134.3, 765.9], image=_tiny_png()),
            Block(kind="image", bbox=[463.6, 729.2, 525.9, 765.9], image=_tiny_png()),
        ],
    )
    doc.pages[6] = Page(
        number=7,
        width=595,
        height=842,
        blocks=[
            Block(
                kind="paragraph",
                text="которой устанавливается равенство",
                bbox=[0, 0, 10, 10],
            ),
            Block(
                kind="paragraph",
                text="Полет самолета на первых режимах выполняется",
                bbox=[0, 0, 10, 10],
            ),
            Block(kind="image", bbox=[226.5, 90.3, 289.0, 128.6], image=_tiny_png()),
        ],
    )
    doc.pages[7] = Page(
        number=8,
        width=595,
        height=842,
        blocks=[
            Block(kind="paragraph", text="пропорционально", bbox=[0, 0, 10, 10]),
            Block(kind="image", bbox=[158.2, 419.4, 182.7, 458.0], image=_tiny_png()),
        ],
    )
    doc.pages[8] = Page(
        number=9,
        width=595,
        height=842,
        blocks=[
            Block(
                kind="paragraph",
                text="Однако отношение для всех высот",
                bbox=[0, 0, 10, 10],
            ),
            Block(kind="image", bbox=[192.1, 287.9, 211.5, 323.5], image=_tiny_png()),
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


def _shape_table(
    rows: int,
    cols: int,
    *,
    texts: dict[tuple[int, int], str] | None = None,
    rotation: float = 0.0,
    fill0: str = "",
) -> Table:
    values = [["" for _ in range(cols)] for _ in range(rows)]
    if texts:
        for (row, col), text in texts.items():
            values[row][col] = text
    cells = [
        [TableCell(text=values[r][c]) if values[r][c] else None for c in range(cols)]
        for r in range(rows)
    ]
    cells[0][0] = cells[0][0] or TableCell(text="")
    for row in cells:
        for cell in row:
            if cell is not None:
                cell.rotation = rotation
    if fill0:
        cells[0][0].fill = fill0
    return Table(
        rows=values,
        col_edges=[float(i * 50) for i in range(cols + 1)],
        row_edges=[float(i * 20) for i in range(rows + 1)],
        cells=cells,
    )


def _table_block(rows: int, cols: int, **kwargs) -> Block:
    table = _shape_table(rows, cols, **kwargs)
    return Block(kind="table", bbox=[0, 0, cols * 50.0, rows * 20.0], table=table)


def _mir_doc() -> Document:
    pages = _base_doc(370).pages
    # 52 filler tables + 12 target tables = 64 logical tables.
    for index in range(52):
        pages[index].blocks.append(_table_block(2, 2, texts={(0, 0): "a"}))

    def set_page(number: int, *, width=419.52, height=595.32, blocks=None):
        pages[number - 1] = Page(
            number=number,
            width=width,
            height=height,
            blocks=list(blocks or []),
        )

    set_page(
        100,
        width=595.32,
        height=419.52,
        blocks=[
            Block(
                kind="paragraph",
                text="\u0414\u0438\u043d\u0430\u043c\u0438\u043a\u0430 \u0422\u0430\u0431\u043b\u0438\u0446\u0430 3 354,0",
                bbox=[0, 0, 10, 10],
            ),
            _table_block(7, 13),
            _table_block(11, 14),
        ],
    )
    set_page(
        165,
        width=595.32,
        height=419.52,
        blocks=[
            _table_block(
                8,
                15,
                texts={
                    (1, 12): "\u0437\u0434\u0440\u0430\u0432\u043e\u043e\u0445\u0440\u0430\u043d\u0435\u043d\u0438\u0435",
                    (1, 14): "\u0441\u0435\u0440\u0432\u0438\u0441\u043d\u044b\u0439 \u0441\u0435\u043a\u0442\u043e\u0440",
                },
                rotation=90.0,
            )
        ],
    )
    set_page(166, width=595.32, height=419.52)
    set_page(
        322,
        width=595.32,
        height=419.52,
        blocks=[
            _table_block(
                10,
                13,
                texts={(4, 0): "\u041f\u0440\u043e\u0444\u0438\u043b\u044c I"},
            )
        ],
    )
    set_page(
        323,
        width=595.32,
        height=419.52,
        blocks=[
            _table_block(
                19,
                13,
                texts={
                    (1, 0): "\u041f\u0440\u043e\u0444\u0438\u043b\u044c II",
                    (14, 0): "\u041f\u0440\u043e\u0444\u0438\u043b\u044c V",
                },
            )
        ],
    )
    set_page(
        69,
        blocks=[
            _table_block(
                25,
                11,
                texts={
                    (1, 0): "\u0410\u043c\u0443\u0440\u0441\u043a\u0430\u044f \u043e\u0431\u043b\u0430\u0441\u0442\u044c",
                    (7, 0): "\u0421\u0430\u0445\u0430\u043b\u0438\u043d\u0441\u043a\u0430\u044f \u043e\u0431\u043b\u0430\u0441\u0442\u044c",
                },
            )
        ],
    )
    set_page(200, blocks=[_table_block(13, 7)])
    set_page(
        207,
        blocks=[
            _table_block(
                8,
                5,
                texts={(0, 0): "\u0423\u0440\u043e\u0432\u0435\u043d\u044c \u0431\u044e\u0434\u0436\u0435\u0442\u0430"},
            )
        ],
    )
    set_page(221, blocks=[_table_block(8, 2)])
    set_page(
        225,
        blocks=[_table_block(7, 4, fill0="#8DB3E2")],
    )
    set_page(
        257,
        blocks=[
            _table_block(
                10,
                2,
                texts={
                    (0, 0): "\u0420\u043e\u0441\u0430\u0442\u043e\u043c",
                    (2, 0): "\u0410\u0420\u041c\u0417",
                    (4, 0): "\u0422\u0412\u042d\u041b",
                },
            )
        ],
    )
    set_page(264, blocks=[_table_block(14, 4)])

    def image_block(bbox):
        return Block(kind="image", bbox=bbox, image=_tiny_png())

    set_page(81, blocks=[image_block((56.7, 110.3, 357.3, 303.6))])
    set_page(83, blocks=[image_block((60.3, 67.0, 356.6, 253.4))])
    set_page(84, blocks=[image_block((60.3, 67.0, 356.6, 253.4))])
    set_page(101, blocks=[image_block((59.9, 311.0, 357.5, 450.6))])
    set_page(170, blocks=[image_block((54.1, 130.3, 364.5, 545.0))])
    set_page(251, blocks=[image_block((58.3, 172.0, 357.3, 347.5))])

    for page in pages[:200]:
        page.blocks.append(Block(kind="paragraph", text="x" * 4000, bbox=[0, 0, 10, 10]))
    return Document(pages=pages)


def test_mir_check_structure():
    module = _load_quality_cases()
    assert module.check_mir(_mir_doc()) == []
    assert any("expected 370" in e for e in module.check_mir(_base_doc(1)))

    broken = _mir_doc()
    broken.pages[99].blocks = list(broken.pages[99].blocks)
    for block in broken.pages[99].blocks:
        if block.table is not None:
            block.table = _shape_table(7, 12)
            break
    assert module.check_mir(broken)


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
