#!/usr/bin/env python3
"""Generate the synthetic fixture PDFs (invented content, no real papers).

Run from the repo root:

    uv run --with reportlab --with pillow tests/fixtures/gen/gen.py

Output is deterministic (fixed PDF dates and ids), so regenerating gives identical bytes.

* doe1999combloop.pdf: 3 pages, two columns, running header and page numbers, a word
  hyphenated across a line break, and a References section on the last page.
* roe1983cavity.pdf: 2 pages; page 1 has text, page 2 is an image only (rasterised text,
  no text layer), so the extractor flags it for OCR.
"""
import io
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont
from reportlab.lib.pagesizes import A4
from reportlab.lib.utils import ImageReader
from reportlab.pdfgen import canvas

OUT = Path(__file__).resolve().parents[1] / "vault/SYSTEM/BIBLIB"
W, H = A4
LEFT, COL_W, GAP, TOP, LEAD = 56, 230, 20, H - 100, 13

COMB = {
    1: (
        "Fig. 1 and the abstract frame the problem.",
        [
            ("title", "A Tunable Fiber Loop Comb Generator"),
            ("h", "Abstract"),
            "We describe a synthetic optical comb generator built around a phase",
            "modulator inside an amplified fiber loop. The loop gives exact",
            "referencing to a supplied microwave frequency and a tunable comb",
            "line spacing. Up to 100 comb lines are produced within a 40 dB",
            "envelope, with spacings adjustable from 1 to 25 GHz.",
            ("h", "I. Introduction"),
            "Dense channel plans need many evenly spaced optical carriers. A",
            "fiber loop comb generator offers an alternative to multi-frequency",
            "lasers and to nonlinear mixing in dispersion shifted fiber. In this",
            "letter we report a compact all fiber design whose line spacing is",
            "set by one microwave synthesizer. The same loop can be pumped at",
            "980 nm and tuned over the full gain band of the amplifier.",
            "The remaining sections describe the setup, the measured spectra",
            "and the limits set by the electro-mag-",
            "netic bandwidth of the modulator.",
        ],
    ),
    2: (
        "",
        [
            ("h", "II. Experimental results"),
            "The loop contains about three metres of doped fiber. The comb line",
            "spacing is set with a low noise synthesizer driving the phase",
            "modulator through a power amplifier. With a modulation index of",
            "1.8 the spectrum follows a Bessel function envelope.",
            "When using a narrow linewidth tunable laser as the reference source",
            "it was found necessary to broaden the linewidth in order to",
            "suppress Brillouin induced instability in the comb spectrum.",
            "To generate the maximum number of comb lines, the modulation",
            "frequency should be a harmonic of the round trip frequency of the",
            "fiber loop. Spectra were recorded with an optical spectrum",
            "analyzer at a resolution of 0.1 nm.",
            ("h", "III. Discussion"),
            "The measured spacing tracked the synthesizer within the resolution",
            "of the analyzer. Loop length drift is the dominant source of line",
            "power fluctuation and is not stabilised in this synthetic setup.",
        ],
    ),
    3: (
        "",
        [
            ("h", "IV. Conclusion"),
            "A tunable fiber loop comb generator with exact microwave",
            "referencing was demonstrated. Future work will add active",
            "stabilisation of the loop length and extend the span.",
            ("h", "References"),
            "[1] A. Author, Injection locking of lasers to a comb, J. Synth.",
            "Phys. 1, 1 (1990).",
            "[2] B. Writer, Phase modulation in resonant cavities, J. Synth.",
            "Phys. 2, 10 (1992).",
            "[3] C. Scribe, Brillouin enhanced fiber lasers, J. Synth. Phys.",
            "3, 20 (1995).",
        ],
    ),
}


def two_column_page(c, n, lines):
    c.setFont("Helvetica-Oblique", 8)
    c.drawString(LEFT, H - 40, "Journal of Synthetic Physics, Vol. 11, No. 5, May 1999")
    c.drawRightString(W - LEFT, H - 40, f"{n}")
    y, col, x = TOP, 0, LEFT
    for item in lines:
        if isinstance(item, tuple) and item[0] == "title":
            c.setFont("Helvetica-Bold", 15)
            c.drawString(LEFT, H - 70, item[1])
            continue
        if isinstance(item, tuple):
            y -= 6
            c.setFont("Helvetica-Bold", 10)
            c.drawString(x, y, item[1])
            y -= LEAD
            continue
        c.setFont("Times-Roman", 9.5)
        c.drawString(x, y, item)
        y -= LEAD
        if y < 90 and col == 0:
            col, x, y = 1, LEFT + COL_W + GAP, TOP
    c.showPage()


def comb_pdf(path):
    c = canvas.Canvas(str(path), pagesize=A4, invariant=1)
    c.setTitle("A Tunable Fiber Loop Comb Generator (synthetic)")
    c.setAuthor("J. Doe")
    for n, (_, lines) in COMB.items():
        two_column_page(c, n, lines)
    c.save()


def scan_image(text_lines):
    img = Image.new("L", (1240, 1754), 255)
    d = ImageDraw.Draw(img)
    try:
        font = ImageFont.load_default(size=34)
    except TypeError:
        font = ImageFont.load_default()
    y = 200
    for line in text_lines:
        d.text((140, y), line, fill=0, font=font)
        y += 60
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    buf.seek(0)
    return ImageReader(buf)


def cavity_pdf(path):
    c = canvas.Canvas(str(path), pagesize=A4, invariant=1)
    c.setTitle("Cavity Enhanced Emission of a Model Atom (synthetic)")
    c.setAuthor("R. Roe")
    c.setFont("Helvetica-Bold", 14)
    c.drawString(56, H - 80, "Cavity Enhanced Emission of a Model Atom")
    c.setFont("Times-Roman", 10)
    for i, line in enumerate(
        [
            "We study the cavity enhanced spontaneous emission of a single model",
            "atom coupled to a resonant microwave cavity. The emission rate is",
            "enhanced by a factor set by the cavity quality factor and the",
            "detuning between the atomic transition and the cavity mode.",
        ]
    ):
        c.drawString(56, H - 110 - 14 * i, line)
    c.showPage()
    img = scan_image(
        [
            "Appendix (scanned page)",
            "The rate enhancement follows a Lorentzian",
            "in the cavity detuning. Measured values",
            "agree with the model within ten percent.",
        ]
    )
    c.drawImage(img, 0, 0, width=W, height=H)
    c.showPage()
    c.save()


if __name__ == "__main__":
    for key, fn in (("doe1999combloop", comb_pdf), ("roe1983cavity", cavity_pdf)):
        d = OUT / key
        d.mkdir(parents=True, exist_ok=True)
        fn(d / f"{key}.pdf")
        print("wrote", d / f"{key}.pdf")
