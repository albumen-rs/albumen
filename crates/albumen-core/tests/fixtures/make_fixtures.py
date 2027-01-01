# Makes the test fixtures beside this script. Run from any directory:
#   python -I make_fixtures.py
#
# Each image is 400 x 100 and carries one EXIF orientation, 2 to 8. Upright
# it is 100 x 400 for tags 5 to 8 (turned about) and stays 400 x 100 for
# tags 2 to 4 (flipped), so a thumbnail that applies the tag is 64 x 256
# for the first group and 256 x 64 for the second. See ../thumbs.rs.

from pathlib import Path

from PIL import Image

here = Path(__file__).resolve().parent
image = Image.linear_gradient("L").resize((400, 100)).convert("RGB")
for tag in range(2, 9):
    exif = Image.Exif()
    exif[0x0112] = tag
    name = f"exif-{tag}.jpg"
    image.save(here / name, exif=exif)
    print("wrote", name)

# A camera with no clock writes zeros for the date taken. It is "no date",
# not the year 0. Date and time go in the Exif sub-IFD, as cameras write
# them (kamadak-exif reads DateTimeOriginal only there). See ../metadata.rs.
image = Image.linear_gradient("L").resize((96, 64)).convert("RGB")
exif = Image.Exif()
exif[0x8769] = {36867: "0000:00:00 00:00:00"}
image.save(here / "exif-zero-date.jpg", exif=exif)
print("wrote exif-zero-date.jpg")
