# Builds HoverSky's app icon (assets/icon.svg) in 3D and renders two transparent layers in one run:
#   icon-layer.png   1024x1024, straight top-down, for the 256 ico entry and assets/icon-512.png
#   social-layer.png 1280x640, tilted, for assets/social-preview-blender.png
# Run: blender.exe -b --factory-startup -P assets/blender/render.py
# Then: python assets/blender/make_assets.py
# Layers go to target/blender/ (ignored by git).
import math, os
import bpy, bmesh

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "..", "target", "blender")

# Same numbers as assets/icon.svg in its 64-unit grid; 16 units = 1 Blender unit.
PLATE, BLUE, ORANGE = "#14161B", "#4AA8FF", "#FF6B4A"
U = 1 / 16
CORNER, R_IN, R_OUT = 14 * U, 14 * U, 24 * U  # ring: radius 19, stroke 10
SEG = 128


def lin(hex_):
    c = [int(hex_[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    return (*[x / 12.92 if x <= 0.04045 else ((x + 0.055) / 1.055) ** 2.4 for x in c], 1.0)


def material(name, hex_, rough, spec=0.15):
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    p = m.node_tree.nodes["Principled BSDF"]
    p.inputs["Base Color"].default_value = lin(hex_)
    p.inputs["Roughness"].default_value = rough
    p.inputs["Specular IOR Level"].default_value = spec
    return m


def finish(ob, depth, bevel):
    so = ob.modifiers.new("solid", "SOLIDIFY")
    so.thickness, so.offset = depth, -1
    bev = ob.modifiers.new("bevel", "BEVEL")
    bev.width, bev.segments, bev.limit_method = bevel, 4, "ANGLE"


def link(name, bm, parent):
    me = bpy.data.meshes.new(name)
    bm.to_mesh(me)
    bm.free()
    ob = bpy.data.objects.new(name, me)
    bpy.context.collection.objects.link(ob)
    ob.parent = parent
    return ob


def arc(r, a0, a1, steps, cx=0.0, cy=0.0):
    return [(cx + r * math.cos(a0 + (a1 - a0) * i / steps), cy + r * math.sin(a0 + (a1 - a0) * i / steps))
            for i in range(steps + 1)]


bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
root = bpy.data.objects.new("root", None)
scene.collection.objects.link(root)

# Dark rounded square plate.
c = 2.0 - CORNER
square = []
for cx, cy, a in ((c, c, 0), (-c, c, 90), (-c, -c, 180), (c, -c, 270)):
    square += arc(CORNER, math.radians(a), math.radians(a + 90), 16, cx, cy)
bm = bmesh.new()
bm.faces.new([bm.verts.new((x, y, 0.0)) for x, y in square])
plate = link("plate", bm, root)
plate.data.materials.append(material("plate", PLATE, 0.35, 0.03))  # low sheen keeps the dark plate dark
finish(plate, 0.4, 0.1)

# Ring as one mesh (no seam where the halves meet): left half blue, right half orange, like the svg.
bm = bmesh.new()
z = 0.12
outer = [bm.verts.new((R_OUT * math.cos(a), R_OUT * math.sin(a), z))
         for a in (math.pi / 2 + 2 * math.pi * i / SEG for i in range(SEG))]
inner = [bm.verts.new((R_IN * math.cos(a), R_IN * math.sin(a), z))
         for a in (math.pi / 2 + 2 * math.pi * i / SEG for i in range(SEG))]
for i in range(SEG):
    j = (i + 1) % SEG
    f = bm.faces.new((outer[i], outer[j], inner[j], inner[i]))
    f.material_index = 0 if i < SEG // 2 else 1  # starts at the top and runs counter-clockwise: left side first
bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
if bm.faces[0].normal.z < 0:
    bmesh.ops.reverse_faces(bm, faces=bm.faces)
ring = link("ring", bm, root)
ring.data.materials.append(material("blue", BLUE, 0.3))
ring.data.materials.append(material("orange", ORANGE, 0.3))
finish(ring, 0.2, 0.04)

# Soft sun from the upper left; an even world light keeps the colors true.
sun = bpy.data.lights.new("sun", "SUN")
sun.energy, sun.angle = 1.2, math.radians(12)
sun_ob = bpy.data.objects.new("sun", sun)
sun_ob.rotation_euler = (math.radians(32), 0, math.radians(-135))
scene.collection.objects.link(sun_ob)
world = bpy.data.worlds.new("world")
world.use_nodes = True
bg = world.node_tree.nodes["Background"]
bg.inputs["Color"].default_value = (1, 1, 1, 1)
bg.inputs["Strength"].default_value = 0.65
scene.world = world

cam_data = bpy.data.cameras.new("cam")
cam_data.type = "ORTHO"
cam = bpy.data.objects.new("cam", cam_data)
scene.collection.objects.link(cam)
scene.camera = cam

engines = bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items.keys()
scene.render.engine = next(e for e in engines if "EEVEE" in e)
r = scene.render
r.film_transparent = True
r.image_settings.file_format = "PNG"
r.image_settings.color_mode = "RGBA"
scene.view_settings.view_transform = "Standard"


def render(name, w, h, scale, cam_x, tilt):
    r.resolution_x, r.resolution_y = w, h
    cam_data.ortho_scale = scale
    cam.location = (cam_x, 0, 10)
    root.rotation_euler = tilt
    r.filepath = os.path.abspath(os.path.join(OUT, name))
    bpy.ops.render.render(write_still=True)
    print("RENDERED", r.engine, r.filepath)


# Top-down, the square edge to edge, so the layout matches the svg.
render("icon-layer.png", 1024, 1024, 4.0, 0.0, (0, 0, 0))
# Tilted toward the viewer and placed on the left third; the text goes on the right.
render("social-layer.png", 1280, 640, 12.0, 3.0, (math.radians(-22), math.radians(16), math.radians(-6)))
