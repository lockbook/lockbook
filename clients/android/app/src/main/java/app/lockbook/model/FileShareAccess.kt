package app.lockbook.model

import net.lockbook.File

internal data class FileShareRecipient(
    val username: String,
    val mode: File.ShareMode?,
    val inheritedFrom: String? = null,
    val removable: Boolean = false,
)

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
    val owner = file.owner
    val myGrants =
        sources.flatMap { source ->
            source.shares.filter { it.sharedWith.equals(currentUsername, ignoreCase = true) }
        }
    val canWrite = owner.equals(currentUsername, ignoreCase = true) || myGrants.any { it.mode == File.ShareMode.Write }
    val recipients = mutableMapOf<String, FileShareRecipient>()
    if (isOtherKnownUsername(owner, currentUsername)) {
        recipients[owner.lowercase()] = FileShareRecipient(owner, mode = null)
    }

    // Keep the direct grant and the nearest folder that will still grant access after removal.
    sources.forEachIndexed { index, source ->
        val via by lazy {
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
            if (!isOtherKnownUsername(username, currentUsername) || username.equals(owner, ignoreCase = true)) continue
            val key = username.lowercase()
            val existing = recipients[key]
            if (existing == null) {
                recipients[key] =
                    FileShareRecipient(
                        username,
                        share.mode,
                        inheritedFrom = if (index == 0) null else via,
                        removable = index == 0 && canWrite,
                    )
            } else if (index > 0 && existing.inheritedFrom == null) {
                recipients[key] = existing.copy(inheritedFrom = via)
            }
        }
    }
    return FileShareAccess(
        recipients.values.sortedWith(compareBy({ it.mode?.ordinal?.plus(1) ?: 0 }, { it.username.lowercase() })),
        sharedWithMe = myGrants.any { !it.sharedBy.equals(currentUsername, ignoreCase = true) },
    )
}
