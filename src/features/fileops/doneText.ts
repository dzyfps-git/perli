/** The past tense of the words a job's title starts with, once the job is over. */
const DONE: [string, string][] = [
  ["Making a copy to share of", "Made a copy to share of"],
  ["Saving the attachments of", "Saved the attachments of"],
  ["Moving into a new folder", "Moved into a new folder"],
  ["Emptying the Recycle Bin", "Emptied the Recycle Bin"],
  ["Copying", "Copied"],
  ["Moving", "Moved"],
  ["Renaming", "Renamed"],
  ["Creating", "Created"],
  ["Linking to", "Linked to"],
  ["Compressing", "Compressed"],
  ["Extracting", "Extracted"],
  ["Tagging", "Tagged"],
  ["Untagging", "Untagged"],
  ["Deleting", "Deleted"],
  ["Restoring", "Restored"],
  ["Saving", "Saved"],
  ["Turning", "Turned"],
  ["Resizing", "Resized"],
  ["Converting", "Converted"],
  ["Cropping", "Cropped"],
  ["Undoing", "Undone"],
  ["Redoing", "Redone"],
];

/**
 * What a finished job did, in a few words: "Copying b.txt" becomes "Copied b.txt", and
 * "Recycling 2 items" becomes "2 items in the Recycle Bin". A cancelled job says so first.
 * A title it doesn't know stays as it is, followed by the job's own note.
 */
export function doneText(title: string, note: string, cancelled: boolean) {
  if (cancelled) return `Cancelled: ${title}`;
  if (title.startsWith("Recycling ")) return `${title.slice("Recycling ".length)} in the Recycle Bin`;
  for (const [doing, did] of DONE) {
    if (title === doing) return did;
    if (title.startsWith(`${doing} `)) return `${did}${title.slice(doing.length)}`;
  }
  return `${title}: ${note}`;
}
