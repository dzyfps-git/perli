import assert from "node:assert/strict";
import { test } from "node:test";
import { doneText } from "./doneText.ts";

test("a finished job's title turns to the past", () => {
  assert.equal(doneText("Copying b.txt", "Done", false), "Copied b.txt");
  assert.equal(doneText("Moving 3 items", "Done", false), "Moved 3 items");
  assert.equal(doneText("Renaming to c.txt", "Done", false), "Renamed to c.txt");
  assert.equal(doneText("Moving into a new folder 2 items", "Done", false), "Moved into a new folder 2 items");
  assert.equal(doneText("Emptying the Recycle Bin", "Done", false), "Emptied the Recycle Bin");
  assert.equal(doneText("Undoing", "Done", false), "Undone");
});

test("a delete says where the files went", () => {
  assert.equal(doneText("Recycling 2 items", "In the Recycle Bin", false), "2 items in the Recycle Bin");
  assert.equal(doneText("Recycling a.txt", "In the Recycle Bin", false), "a.txt in the Recycle Bin");
});

test("a word it doesn't know keeps the title and adds the note", () => {
  assert.equal(doneText("Copyingfoo", "Done", false), "Copyingfoo: Done");
  assert.equal(doneText("Syncing Photos", "Done", false), "Syncing Photos: Done");
});

test("a cancelled job says so first", () => {
  assert.equal(doneText("Copying b.txt", "Cancelled", true), "Cancelled: Copying b.txt");
});
