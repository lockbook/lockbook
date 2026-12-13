package app.lockbook.model

import net.lockbook.File

internal data class FileShareRecipient(
    val username: String,
    val mode: File.ShareMode?,
    val inheritedFrom: String? = null,
) {
    val removable: Boolean get() = mode != null && inheritedFrom == null
}

internal data class FileShareAccess(
    val recipients: List<FileShareRecipient>,
    val sharedWithMe: Boolean,
)

internal fun isOtherKnownUsername(
    username: String,
    currentUsername: String?,
): Boolean =
    when (username.trim().lowercase()) {
        "", "<unknown>", "<unkown>" -> false
        else -> !username.equals(currentUsername, ignoreCase = true)
    }

internal fun fileShareAccess(
    file: File,
    files: Map<String, File>,
    currentUsername: String?,
): FileShareAccess {
    val visited = mutableSetOf<String>()
    val sources =
        generateSequence(file) { current -> if (current.isRoot) null else files[current.parent] }
            .takeWhile { visited.add(it.id) }
            .toList()
    val recipients = mutableListOf<FileShareRecipient>()
    val seen = mutableSetOf<String>()
    val owner = file.owner
    seen.add(owner.lowercase())
    if (isOtherKnownUsername(owner, currentUsername)) {
        recipients.add(FileShareRecipient(owner, mode = null))
    }

    var sharedWithMe = false
    // Like the desktop roster, keep the first grant: the file itself, then its nearest ancestors.
    sources.forEachIndexed { index, source ->
        val via =
            if (index == 0) {
                null
            } else {
                val path =
                    sources
                        .drop(index)
                        .asReversed()
                        .filterNot { it.isRoot }
                        .joinToString("/") { it.name }
                if (path.isEmpty()) "/" else "/$path/"
            }
        for (share in source.shares) {
            val username = share.sharedWith
            if (username.equals(currentUsername, ignoreCase = true) && !share.sharedBy.equals(currentUsername, ignoreCase = true)) {
                sharedWithMe = true
            }
            if (isOtherKnownUsername(username, currentUsername) && seen.add(username.lowercase())) {
                recipients.add(FileShareRecipient(username, share.mode, via))
            }
        }
    }
    return FileShareAccess(
        recipients.sortedWith(compareBy({ it.mode?.ordinal?.plus(1) ?: 0 }, { it.username.lowercase() })),
        sharedWithMe,
    )
}
