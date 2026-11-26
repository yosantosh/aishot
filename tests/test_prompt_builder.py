"""Tests for dual-image preparation, click reticle annotation, and prompt builder."""

import os
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from prompt_builder import build_initial_prompt, prepare_llm_images


class TestPromptBuilder(unittest.TestCase):
    def test_single_click_annotation_and_resize(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            td_path = Path(td)
            full = td_path / "full.png"
            crop = td_path / "crop.png"

            # Create oversized 3000x2000 full image and 380x150 crop image
            Image.new("RGB", (3000, 2000), color=(240, 240, 240)).save(full)
            Image.new("RGB", (380, 150), color=(255, 255, 255)).save(crop)

            sel = {
                "mode": "area",
                "is_single_click": True,
                "x": 500,
                "y": 400,
                "w": 40,
                "h": 40,
                "crop_x": 330,
                "crop_y": 345,
                "crop_w": 380,
                "crop_h": 150,
                "click_x": 520,
                "click_y": 420,
                "stage_w": 3000,
                "stage_h": 2000,
            }

            llm_full, llm_crop, annotated = prepare_llm_images(str(full), str(crop), sel, td_path / "work")
            self.assertTrue(os.path.exists(llm_full))
            self.assertTrue(os.path.exists(llm_crop))
            self.assertTrue(os.path.exists(annotated))

            with Image.open(llm_full) as im_full:
                self.assertLessEqual(max(im_full.size), 2048)

            with Image.open(annotated) as im_ann:
                self.assertEqual(im_ann.size, (380, 150))
                # Verify red target ring pixels were actually drawn near click point
                cropped_box = im_ann.crop((160, 45, 220, 105))
                px_area = (
                    cropped_box.get_flattened_data()
                    if hasattr(cropped_box, "get_flattened_data")
                    else cropped_box.getdata()
                )
                has_red = any(r > 200 and g < 120 and b < 120 for (r, g, b) in px_area)
                self.assertTrue(has_red)

            prompt = build_initial_prompt(sel)
            self.assertIn("SINGLE CLICK", prompt)
            self.assertIn("Image 1", prompt)
            self.assertIn("Image 2", prompt)


if __name__ == "__main__":
    unittest.main()
