# Opening CAD floor plans (DWG and DXF) in ChillPDF

**Author:** Jorge Maravilla

ChillPDF opens AutoCAD drawings so you can **look at a floor plan, hide or show parts of it, measure it, mark it up and save it as a PDF**. It is a viewer for drawings, not a CAD program: you cannot move walls or redraw objects.

## Which files work where

| File | Windows PC | Android phone |
|---|---|---|
| `.dxf` | ✅ opens directly | ✅ opens directly |
| `.dwg` | ✅ after installing the free ODA File Converter (once) | ❌ open it on the PC, or ask the sender for a DXF or PDF |

## One-time setup for DWG files (Windows)

DWG is AutoCAD's own closed format. ChillPDF converts it with the **ODA File Converter**, a free tool from the Open Design Alliance. The conversion happens on your PC; the drawing is not uploaded anywhere.

1. Open **https://www.opendesign.com/guestfiles/oda_file_converter** in your browser.
2. Under **Windows**, download the **64-bit** installer (a `.msi` file). The site may ask you to accept its licence first.
3. Run the downloaded file and click through with the default choices.
4. Done. ChillPDF finds the converter by itself the next time you open a DWG file.

If you installed it somewhere unusual: ChillPDF › **⋮** › **Settings** › *DWG converter location*, and paste the full path of `ODAFileConverter.exe`.

## Opening a drawing

Any of these work:

- Right-click the file › **Open with** › **ChillPDF**. (Double-clicking keeps opening your current DWG program; ChillPDF does not take that over.)
- In ChillPDF: **Open** (PDFs and drawings), or the **Open CAD drawing** tool on the home screen.
- **Drag** the DWG or DXF file onto the ChillPDF window.
- On the phone: **Open CAD drawing** on the home screen, or *Open with ChillPDF* from your file manager or e-mail app.

The drawing opens as a new tab named like the file, with `.pdf` at the end. A short message tells you the AutoCAD version, how many layers it has, the unit used for measuring, and anything that could not be shown.

## Hiding and showing parts of the plan (layers)

CAD drawings are organised in **layers**: walls on one, furniture on another, dimensions, text, electrical and so on. The **Layers** panel opens on the left by itself (on the phone: **⋮** › **Layers**).

- Untick a layer to hide it, tick it to show it again.
- **Find a layer**: type part of a name (for example `FURN` or `E-`) to filter the list. *Show all* and *Hide all* then only affect the layers that match.
- **Reset** goes back to how the drawing was saved. Layers that were switched off or frozen in AutoCAD start hidden; so does *Defpoints*, which AutoCAD never prints.
- The small number on the right is how many objects are on that layer. The coloured square is the layer's colour.
- Hidden layers are also left out when you **print**. Hiding layers never changes the file.

The same Layers panel appears for **any PDF that has layers**, for example plans exported from AutoCAD, Revit or ArchiCAD.

## Measuring

The drawing's unit (millimetres, metres, inches or feet) is taken from the file and set as the measuring scale for that tab, so the **Measure** tools (Comment tab) show real sizes straight away. When the file does not say which unit it uses, ChillPDF assumes millimetres and tells you.

Check once: measure a wall whose length you know. If it is off, use **View › Scale** to correct it; the correction applies to that drawing only.

## Saving and sharing

Press **Save** to keep the drawing as a normal PDF (vector, sharp at any zoom, with its layers). Anyone can open it in Acrobat, a browser or on a phone, and Acrobat shows the same layers.

## What looks different from AutoCAD

- Text uses standard fonts instead of AutoCAD's `.shx` fonts, so letters look a little different (same size and position).
- White lines are drawn black, and pale colours such as yellow and cyan are darkened, so the plan is readable on white paper.
- Only the drawing itself (model space) is shown, not the layout sheets with title blocks.
- 3D objects, attached pictures, PDF underlays and drawings linked from other files are not shown. The message on opening lists them.

If something important is missing, ask the sender for a PDF export as well.
