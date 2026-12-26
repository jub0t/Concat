# Customizing the workspace

Concat's workspace is made of seats. A seat can show the library, preview,
inspector, timeline, keyframes, or text-to-speech pane, and a seat can be split
into two seats.

## Change the pane in a seat

Use the pane switcher in the top-right corner of a seat. It lists all available
panes and the **Remove panel** action.

Choosing another pane changes only that seat. The same pane can be open in more
than one seat, and changing a seat does not close the underlying tool or discard
its state.

The last remaining seat cannot be removed.

## Move, swap, and split panes

Drag the pane switcher from its corner onto another seat:

- Drop in the **centre** to swap the two panes.
- Drop near the **left**, **right**, **top**, or **bottom** edge to move the
  dragged pane into a new split on that side.

Repeated edge drops create nested splits. A seat needs enough room in the
relevant direction to split; when it is too narrow or short, dropping near an
edge behaves like a centre drop instead.

Removing a seat collapses its split and gives its space to the surviving pane.

## Resize panes

Move the pointer over the gutter between two seats. When the divider highlights,
drag it left/right for a side-by-side split or up/down for a stacked split. The
pane contents reflow to the new size.

## Restore the default arrangement

There is no separate reset-layout button, but **Settings → General → Remember
layout** clears the saved arrangement when it is turned off:

1. Open **Settings → General**.
2. Turn **Remember layout** off. This clears the saved workspace.
3. Restart Concat. The default wide or compact arrangement is used.
4. Turn **Remember layout** on again after the restart if you want future
   changes saved.

A narrow window uses the compact layout, while the wide arrangement is retained
for when the window is widened again.
